use std::pin::Pin;
use std::sync::Arc;
use std::time::Duration;

use anyhow::{Context, bail};
use async_trait::async_trait;
use bollard::Docker;
use bollard::container::LogOutput;
use bollard::errors::Error as DockerError;
use bollard::exec::{CreateExecOptions, ResizeExecOptions, StartExecOptions, StartExecResults};
use bytes::Bytes;
use crc_protocol::TerminalSize;
use futures_util::{StreamExt, TryStreamExt};
use tokio::io::{AsyncWrite, AsyncWriteExt};
use tokio::sync::{Mutex, watch};

use crate::agents::{TerminalAttachment, TerminalControl};
use crate::docker_stream::output_text;

const TERMINAL_ID_ENV: &str = "CRC_TERMINAL_ID";
const TERMINATE_ATTEMPTS: usize = 20;
const TERMINATE_RETRY: Duration = Duration::from_millis(250);

const KILL_BY_TERMINAL_ID: &str = r#"for environ in /proc/[0-9]*/environ; do
  if grep -qszxF "CRC_TERMINAL_ID=$1" "$environ"; then
    pid="${environ#/proc/}"
    kill "${pid%/environ}"
  fi
done"#;

type TerminalInput = Pin<Box<dyn AsyncWrite + Send>>;

pub fn docker_status(err: &anyhow::Error) -> Option<u16> {
    match err.downcast_ref::<DockerError>() {
        Some(DockerError::DockerResponseServerError { status_code, .. }) => Some(*status_code),
        Some(_) | None => None,
    }
}

fn is_container_gone(err: &anyhow::Error) -> bool {
    matches!(docker_status(err), Some(404 | 409))
}

pub async fn exec_in_container(docker: &Docker, container_id: &str, cmd: &[impl AsRef<str>]) -> anyhow::Result<()> {
    let cmd: Vec<&str> = cmd.iter().map(AsRef::as_ref).collect();
    let name = cmd[..cmd.len().min(3)].join(" ");
    tokio::time::timeout(docker.timeout(), run_exec(docker, container_id, cmd, &name))
        .await
        .with_context(|| format!("'{name}' did not finish in container {container_id}"))?
}

async fn run_exec(docker: &Docker, container_id: &str, cmd: Vec<&str>, name: &str) -> anyhow::Result<()> {
    let options = CreateExecOptions {
        cmd: Some(cmd),
        attach_stdout: Some(true),
        attach_stderr: Some(true),
        ..CreateExecOptions::default()
    };
    let exec = docker.create_exec(container_id, options).await?;
    let StartExecResults::Attached { output, .. } =
        docker.start_exec(&exec.id, Some(StartExecOptions::default())).await?
    else {
        bail!("Docker detached from '{name}' in container {container_id}");
    };
    let outputs = output.try_collect().await?;
    match docker.inspect_exec(&exec.id).await?.exit_code {
        Some(0) => Ok(()),
        exit_code => {
            let status = exit_code.map_or_else(|| "null".to_string(), |code| code.to_string());
            bail!("'{name}' exited with status {status} in container {container_id}: {}", output_text(outputs).trim())
        }
    }
}

struct TmuxTerminal {
    docker: Docker,
    container_id: String,
    exec_id: String,
    terminal_id: String,
    input: Mutex<Option<TerminalInput>>,
    resizing: Arc<Mutex<()>>,
    closed: watch::Sender<bool>,
}

async fn until_closed(mut closed: watch::Receiver<bool>) {
    let _ = closed.wait_for(|closed| *closed).await;
}

async fn resize_exec(docker: &Docker, exec_id: &str, size: TerminalSize) -> Result<(), DockerError> {
    docker.resize_exec(exec_id, ResizeExecOptions { width: size.cols, height: size.rows }).await
}

impl TmuxTerminal {
    async fn terminate(&self) -> anyhow::Result<()> {
        let Self { docker, container_id, exec_id, terminal_id, .. } = self;
        for _ in 0..TERMINATE_ATTEMPTS {
            if docker.inspect_exec(exec_id).await?.exit_code.is_some() {
                return Ok(());
            }
            exec_in_container(docker, container_id, &["sh", "-c", KILL_BY_TERMINAL_ID, "sh", terminal_id]).await?;
            tokio::time::sleep(TERMINATE_RETRY).await;
        }
        bail!(
            "Terminal {terminal_id} is still attached to container {container_id} after {TERMINATE_ATTEMPTS} attempts to end it"
        )
    }
}

#[async_trait]
impl TerminalControl for TmuxTerminal {
    async fn write(&self, data: Bytes) -> anyhow::Result<()> {
        let send = async {
            let mut input = self.input.lock().await;
            let input = input.as_mut().context("The terminal is closed")?;
            input.write_all(&data).await?;
            input.flush().await?;
            Ok(())
        };
        tokio::select! {
            sent = send => sent,
            () = until_closed(self.closed.subscribe()) => bail!("The terminal is closed"),
        }
    }

    async fn resize(&self, size: TerminalSize) -> anyhow::Result<()> {
        let _turn = self.resizing.lock().await;
        Ok(resize_exec(&self.docker, &self.exec_id, size).await?)
    }

    async fn exit_reason(&self) -> anyhow::Result<String> {
        Ok(match self.docker.inspect_exec(&self.exec_id).await?.exit_code {
            None => "The connection to the container was lost".to_string(),
            Some(code) => format!("The agent's terminal session is not running (tmux exited with status {code})"),
        })
    }

    async fn dispose(&self) -> anyhow::Result<()> {
        self.closed.send_replace(true);
        self.input.lock().await.take();
        match self.terminate().await {
            Err(err) if is_container_gone(&err) => Ok(()),
            terminated => terminated,
        }
    }
}

pub async fn attach_tmux(
    docker: &Docker,
    container_id: &str,
    session: &str,
    size: TerminalSize,
) -> anyhow::Result<TerminalAttachment> {
    let terminal_id = uuid::Uuid::new_v4().to_string();
    let terminal_env = format!("{TERMINAL_ID_ENV}={terminal_id}");
    let options = CreateExecOptions {
        cmd: Some(vec!["tmux", "-u", "attach", "-t", session]),
        env: Some(vec!["TERM=xterm-256color", &terminal_env]),
        tty: Some(true),
        attach_stdin: Some(true),
        attach_stdout: Some(true),
        attach_stderr: Some(true),
        ..CreateExecOptions::default()
    };
    let exec_id = docker.create_exec(container_id, options).await?.id;
    let start = StartExecOptions { tty: true, ..StartExecOptions::default() };
    let StartExecResults::Attached { output, input } = docker.start_exec(&exec_id, Some(start)).await? else {
        bail!("Docker detached from terminal {terminal_id} in container {container_id}");
    };

    let resizing = Arc::new(Mutex::new(()));
    let first_turn = resizing.clone().lock_owned().await;
    tokio::spawn({
        let (docker, exec_id, terminal_id) = (docker.clone(), exec_id.clone(), terminal_id.clone());
        async move {
            if let Err(err) = resize_exec(&docker, &exec_id, size).await {
                tracing::error!("Could not size terminal {terminal_id}: {err}");
            }
            drop(first_turn);
        }
    });

    let closed = watch::Sender::new(false);
    let output = output.map_ok(LogOutput::into_bytes).map_err(anyhow::Error::from);
    Ok(TerminalAttachment {
        output: output.take_until(Box::pin(until_closed(closed.subscribe()))).boxed(),
        control: Arc::new(TmuxTerminal {
            docker: docker.clone(),
            container_id: container_id.to_string(),
            exec_id,
            terminal_id,
            input: Mutex::new(Some(input)),
            resizing,
            closed,
        }),
    })
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use parking_lot::Mutex as SyncMutex;
    use tempfile::TempDir;
    use tokio::task::JoinHandle;

    use super::*;
    use crate::testing::fake_docker::FakeDockerDaemon;
    use crate::testing::until;

    const SESSION: &str = "crc-exec-test";

    struct TmuxServer {
        directory: TempDir,
    }

    impl TmuxServer {
        fn start() -> Self {
            let server = Self { directory: tempfile::Builder::new().prefix("crc-tmux-").tempdir().unwrap() };
            let shell = "printf 'ready ✻\\n'; exec cat";
            server.run(&["-f", "/dev/null", "new-session", "-d", "-s", SESSION, "sh", "-c", shell]);
            server
        }

        fn env(&self) -> HashMap<String, String> {
            let directory = self.directory.path().to_str().unwrap().to_string();
            HashMap::from([
                ("PATH".into(), std::env::var("PATH").unwrap()),
                ("HOME".into(), directory.clone()),
                ("TMUX_TMPDIR".into(), directory),
            ])
        }

        fn run(&self, args: &[&str]) -> String {
            let output = std::process::Command::new("tmux")
                .args(args)
                .env_clear()
                .envs(self.env())
                .env("LC_ALL", "C.UTF-8")
                .output()
                .unwrap();
            assert!(output.status.success(), "tmux {args:?}: {}", String::from_utf8_lossy(&output.stderr));
            String::from_utf8(output.stdout).unwrap().trim().to_string()
        }

        fn client_sizes(&self) -> Vec<String> {
            let sizes = self.run(&["list-clients", "-t", SESSION, "-F", "#{client_width}x#{client_height}"]);
            sizes.lines().map(str::to_string).collect()
        }
    }

    impl Drop for TmuxServer {
        fn drop(&mut self) {
            let _ = std::process::Command::new("tmux").arg("kill-server").env_clear().envs(self.env()).status();
        }
    }

    struct Attached {
        control: Arc<dyn TerminalControl>,
        received: Arc<SyncMutex<Vec<u8>>>,
        reader: JoinHandle<()>,
    }

    impl Attached {
        fn output(&self) -> String {
            String::from_utf8_lossy(&self.received.lock()).into_owned()
        }
    }

    fn size(cols: u16, rows: u16) -> TerminalSize {
        TerminalSize { cols, rows }
    }

    async fn attach(daemon: &FakeDockerDaemon, session: &str) -> Attached {
        let TerminalAttachment { mut output, control } =
            attach_tmux(&daemon.docker, "container", session, size(90, 30)).await.unwrap();
        let received = Arc::new(SyncMutex::new(Vec::new()));
        let reader = tokio::spawn({
            let received = received.clone();
            async move {
                while let Some(chunk) = output.next().await {
                    received.lock().extend_from_slice(&chunk.unwrap());
                }
            }
        });
        Attached { control, received, reader }
    }

    fn start() -> (TmuxServer, FakeDockerDaemon) {
        let tmux = TmuxServer::start();
        let daemon = FakeDockerDaemon::start(tmux.env());
        (tmux, daemon)
    }

    #[tokio::test]
    async fn shows_the_session_types_into_it_and_resizes_it() {
        let (tmux, daemon) = start();
        let terminal = attach(&daemon, SESSION).await;
        until("the session to be drawn", || terminal.output().contains("ready ✻")).await;
        until("the initial size", || tmux.client_sizes() == ["90x30"]).await;

        terminal.control.write("héllo\r".into()).await.unwrap();
        let typed_and_echoed = || tmux.run(&["capture-pane", "-p", "-t", SESSION]).matches("héllo").count() == 2;
        until("the typed line and its echo", typed_and_echoed).await;

        terminal.control.resize(size(120, 40)).await.unwrap();
        until("the new size", || tmux.client_sizes() == ["120x40"]).await;
        terminal.control.dispose().await.unwrap();
    }

    #[tokio::test]
    async fn applies_a_resize_only_after_the_previous_one_has_finished_even_if_that_one_failed() {
        let (_tmux, daemon) = start();
        let fail_first = daemon.world.lock().fail_once_released("/resize", 500, "the first resize fails");
        let terminal = attach(&daemon, SESSION).await;
        let control = terminal.control.clone();
        let resized = tokio::spawn(async move { control.resize(size(120, 40)).await });
        until("the first resize", || daemon.world.lock().requested("/resize") == 1).await;
        tokio::time::sleep(Duration::from_millis(50)).await;
        assert_eq!(daemon.world.lock().requested("/resize"), 1);
        assert_eq!(daemon.world.lock().requested("w=90"), 1);

        fail_first.send(()).unwrap();
        resized.await.unwrap().unwrap();
        assert_eq!(daemon.world.lock().requested("/resize"), 2);
        assert_eq!(daemon.world.lock().requested("w=120"), 1);
    }

    #[tokio::test]
    async fn ends_only_its_own_tmux_client_when_disposed() {
        let (tmux, daemon) = start();
        let kept = attach(&daemon, SESSION).await;
        let dropped = attach(&daemon, SESSION).await;
        until("both clients", || tmux.client_sizes().len() == 2).await;

        dropped.control.dispose().await.unwrap();
        assert_eq!(tmux.client_sizes().len(), 1);
        assert!(!kept.reader.is_finished());
        dropped.reader.await.unwrap();
        assert!(dropped.control.write("x".into()).await.is_err());

        kept.control.dispose().await.unwrap();
        assert!(tmux.client_sizes().is_empty());
        tmux.run(&["has-session", "-t", SESSION]);
    }

    #[tokio::test]
    async fn leaves_no_tmux_client_behind_when_disposed_before_the_client_has_started() {
        let (tmux, daemon) = start();
        attach(&daemon, SESSION).await.control.dispose().await.unwrap();
        assert!(tmux.client_sizes().is_empty());
        assert!(daemon.world.lock().execs[0].exit_code.is_some());
    }

    #[tokio::test]
    async fn disposes_quietly_when_the_container_is_gone() {
        let (_tmux, daemon) = start();
        for status in [404, 409] {
            let terminal = attach(&daemon, SESSION).await;
            daemon.world.lock().fail_once("/containers/container/exec", status, "gone");
            terminal.control.dispose().await.unwrap();
        }
        let terminal = attach(&daemon, SESSION).await;
        daemon.world.lock().fail_once("/containers/container/exec", 500, "broken");
        assert!(terminal.control.dispose().await.unwrap_err().to_string().contains("broken"));
    }

    #[tokio::test]
    async fn explains_that_the_session_is_not_running() {
        let (_tmux, daemon) = start();
        let mut terminal = attach(&daemon, "missing").await;
        (&mut terminal.reader).await.unwrap();
        assert!(terminal.output().contains("can't find session"), "{}", terminal.output());
        until("the exit status", || daemon.world.lock().execs[0].exit_code.is_some()).await;
        assert_eq!(
            terminal.control.exit_reason().await.unwrap(),
            "The agent's terminal session is not running (tmux exited with status 1)"
        );
        terminal.control.dispose().await.unwrap();
    }

    #[tokio::test]
    async fn fails_with_the_commands_output_when_it_exits_unsuccessfully() {
        let env = HashMap::from([("PATH".to_string(), std::env::var("PATH").unwrap())]);
        let daemon = FakeDockerDaemon::start(env);
        exec_in_container(&daemon.docker, "container", &["true"]).await.unwrap();
        let failing = ["sh", "-c", "echo broken >&2; exit 3"];
        assert_eq!(
            exec_in_container(&daemon.docker, "container", &failing).await.unwrap_err().to_string(),
            "'sh -c echo broken >&2; exit 3' exited with status 3 in container container: broken"
        );
    }
}
