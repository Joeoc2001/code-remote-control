use std::collections::HashMap;
use std::io::Write;
use std::process::Stdio;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use anyhow::Context;
use async_trait::async_trait;
use bytes::Bytes;
use crc_protocol::{InstanceState, TerminalSize};
use crc_server::agents::{TerminalAttachment, TerminalControl};
use crc_ui_tests::app::{App, with_app_streaming};
use crc_ui_tests::fixtures::{CREATED_AT, container_page_stubs, make_container, make_statuses};
use crc_ui_tests::page::{Element, Find, Page, Role, viewport};
use crc_ui_tests::stub::Streams;
use crc_ui_tests::until;
use futures_util::{StreamExt, stream};
use parking_lot::Mutex;
use serde::Deserialize;
use tempfile::TempDir;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::process::{Child, ChildStdin, Command};
use tokio_util::sync::CancellationToken;

const CONTAINER_ID: &str = "dddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddd";
const SESSION: &str = "crc-browser-test";
const PTY_EXEC: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../server/src/testing/pty-exec.py");
const WITH_CONTROL_ON_FD_3: &str = r#"exec 3<&2 2>/dev/null; exec python3 "$@""#;

struct Tmux {
    directory: TempDir,
    attachable: CancellationToken,
    attach_requests: AtomicUsize,
}

impl Tmux {
    fn start(greeting: &str) -> Arc<Self> {
        let tmux = Tmux {
            directory: tempfile::Builder::new().prefix("crc-terminal-").tempdir().unwrap(),
            attachable: CancellationToken::new(),
            attach_requests: AtomicUsize::new(0),
        };
        tmux.start_session(greeting);
        Arc::new(tmux)
    }

    fn env(&self) -> HashMap<String, String> {
        let directory = self.directory.path().to_str().unwrap().to_string();
        HashMap::from([
            ("PATH".into(), std::env::var("PATH").unwrap()),
            ("HOME".into(), directory.clone()),
            ("TMUX_TMPDIR".into(), directory),
            ("LC_ALL".into(), "C.UTF-8".into()),
        ])
    }

    fn run(&self, args: &[&str]) -> String {
        let output = std::process::Command::new("tmux").args(args).env_clear().envs(self.env()).output().unwrap();
        assert!(output.status.success(), "tmux {args:?}: {}", String::from_utf8_lossy(&output.stderr));
        String::from_utf8(output.stdout).unwrap().trim().to_string()
    }

    fn start_session(&self, greeting: &str) {
        let shell = format!("printf '{greeting}\\n'; exec cat");
        self.run(&["-f", "/dev/null", "new-session", "-d", "-s", SESSION, "sh", "-c", &shell]);
        self.run(&["set", "-g", "status", "off"]);
    }

    fn clients(&self) -> Vec<(u16, u16)> {
        let clients = self.run(&["list-clients", "-F", "#{client_width} #{client_height}"]);
        let size = |line: &str| {
            let (cols, rows) = line.split_once(' ').unwrap();
            (cols.parse().unwrap(), rows.parse().unwrap())
        };
        clients.lines().map(size).collect()
    }

    fn attach_requests(&self) -> usize {
        self.attach_requests.load(Ordering::SeqCst)
    }
}

impl Drop for Tmux {
    fn drop(&mut self) {
        std::process::Command::new("tmux").arg("kill-server").env_clear().envs(self.env()).output().unwrap();
    }
}

struct Attached {
    child: tokio::sync::Mutex<Child>,
    input: tokio::sync::Mutex<ChildStdin>,
    sizes: Mutex<std::io::PipeWriter>,
}

#[async_trait]
impl TerminalControl for Attached {
    async fn write(&self, data: Bytes) -> anyhow::Result<()> {
        Ok(self.input.lock().await.write_all(&data).await?)
    }

    async fn resize(&self, size: TerminalSize) -> anyhow::Result<()> {
        Ok(self.sizes.lock().write_all(format!("{} {}\n", size.rows, size.cols).as_bytes())?)
    }

    async fn exit_reason(&self) -> anyhow::Result<String> {
        let status = self.child.lock().await.wait().await?.code().context("the pty helper was killed")?;
        Ok(format!("The agent's terminal session is not running (tmux exited with status {status})"))
    }

    async fn dispose(&self) -> anyhow::Result<()> {
        Ok(self.child.lock().await.kill().await?)
    }
}

#[async_trait]
impl Streams for Tmux {
    async fn attach_terminal(&self, _container_id: &str, size: TerminalSize) -> anyhow::Result<TerminalAttachment> {
        self.attach_requests.fetch_add(1, Ordering::SeqCst);
        self.attachable.cancelled().await;
        let (control, sizes) = std::io::pipe()?;
        let mut child = Command::new("sh")
            .args(["-c", WITH_CONTROL_ON_FD_3, "sh", PTY_EXEC, "tmux", "-u", "attach", "-t", SESSION])
            .env_clear()
            .envs(self.env())
            .env("TERM", "xterm-256color")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(control)
            .kill_on_drop(true)
            .spawn()?;
        let input = child.stdin.take().context("the pty helper has an input")?;
        let stdout = child.stdout.take().context("the pty helper has an output")?;
        let output = stream::unfold(stdout, |mut stdout| async move {
            let mut buffer = vec![0; 65536];
            match stdout.read(&mut buffer).await {
                Ok(0) => None,
                Ok(length) => {
                    buffer.truncate(length);
                    Some((Ok(Bytes::from(buffer)), stdout))
                }
                Err(err) => Some((Err(err.into()), stdout)),
            }
        });
        let attached = Attached { child: child.into(), input: input.into(), sizes: Mutex::new(sizes) };
        attached.resize(size).await?;
        Ok(TerminalAttachment { output: output.boxed(), control: Arc::new(attached) })
    }
}

fn with_session(test: impl AsyncFnOnce(&App, &Tmux)) {
    let tmux = Tmux::start("agent ready ✻");
    let container =
        crc_protocol::ManagedContainer { id: CONTAINER_ID.into(), ..make_container("terminal", CREATED_AT, "running") };
    let stubs = container_page_stubs(&container, &make_statuses(InstanceState::Working, Some("A task")));
    with_app_streaming(stubs, tmux.clone(), async |app| test(app, &tmux).await);
}

async fn open_at(app: &App, width: u32, height: u32) -> Page {
    let page = app.page_with(viewport(width, height)).await;
    page.goto_without_settling(&format!("/view/{CONTAINER_ID}")).await;
    page
}

async fn open(app: &App, tmux: &Tmux) -> Page {
    tmux.attachable.cancel();
    let page = open_at(app, 1280, 800).await;
    screen(&page).text("agent ready ✻").appears().await;
    page
}

fn screen(page: &Page) -> Element {
    page.css(".xterm-rows")
}

#[test]
fn draws_the_session_sends_keystrokes_follows_the_pages_size_and_detaches_on_leaving() {
    with_session(async |app, tmux| {
        let page = open(app, tmux).await;
        page.type_text("hello from the browser").await;
        page.press("Enter").await;
        let captured = || tmux.run(&["capture-pane", "-p", "-t", SESSION]);
        until("the input and its echo", || captured().matches("hello from the browser").count() == 2).await;
        screen(&page).text("hello from the browser").nth(1).appears().await;

        let wide = tmux.clients()[0];
        page.resize(600, 500).await;
        until("tmux to be resized", || tmux.clients()[0] != wide).await;
        let (cols, rows) = tmux.clients()[0];
        assert!(cols < wide.0 && rows < wide.1, "{wide:?} became {:?}", (cols, rows));
        page.css(".xterm-rows > div").comes_to_count(rows.into()).await;

        page.text("← Back").click().await;
        until("tmux to be detached", || tmux.clients().is_empty()).await;
    });
}

#[test]
fn uses_the_pages_latest_size_when_it_changes_while_the_terminal_is_opening() {
    with_session(async |app, tmux| {
        let page = open_at(app, 1280, 800).await;
        until("the terminal to start opening", || tmux.attach_requests() == 1).await;
        let rows = page.css(".xterm-rows > div");
        let initial = rows.count().await;

        page.resize(600, 500).await;
        rows.nth(initial as i32 - 1).disappears().await;
        let resized = rows.count().await;
        assert!(resized < initial);
        tmux.attachable.cancel();

        screen(&page).text("agent ready ✻").appears().await;
        let latest = || tmux.clients().first().is_some_and(|(_, rows)| usize::from(*rows) == resized);
        until("tmux to take the latest size", latest).await;
        page.close().await;
        until("tmux to be detached", || tmux.clients().is_empty()).await;
    });
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Measured {
    overflow: f64,
    font_size: f64,
}

#[test]
fn keeps_the_terminal_inside_a_phones_screen_without_zooming_on_focus() {
    with_session(async |app, tmux| {
        tmux.attachable.cancel();
        let page = open_at(app, 390, 844).await;
        screen(&page).text("agent ready").appears().await;
        let script = "() => ({
            overflow: document.documentElement.scrollWidth - innerWidth,
            fontSize: parseFloat(getComputedStyle(document.querySelector('.xterm-helper-textarea')).fontSize),
        })";
        let measured: Measured = page.eval(script, ()).await;
        assert_eq!(measured.overflow, 0.0);
        assert!(measured.font_size >= 16.0, "iOS zooms into a {}px input", measured.font_size);
    });
}

#[test]
fn reattaches_after_losing_the_server_leaving_one_tmux_client() {
    with_session(async |app, tmux| {
        let page = open(app, tmux).await;
        app.set_reachable(false);
        page.text("Reconnecting…").appears().await;
        app.set_reachable(true);
        page.text("Reconnecting…").disappears().await;

        tmux.run(&["send-keys", "-t", SESSION, "-l", "typed after the drop"]);
        screen(&page).text("typed after the drop").appears().await;
        until("the lost terminal to be detached", || tmux.clients().len() == 1).await;
    });
}

#[test]
fn reattaches_on_returning_to_the_page_leaving_one_tmux_client_that_still_takes_input() {
    with_session(async |app, tmux| {
        let page = open(app, tmux).await;
        page.return_to().await;
        let reattached = || tmux.attach_requests() == 2 && tmux.clients().len() == 1;
        until("the terminal to be re-attached", reattached).await;

        screen(&page).text("agent ready").appears().await;
        page.type_text("typed after returning").await;
        screen(&page).text("typed after returning").appears().await;
    });
}

#[test]
fn says_why_the_terminal_is_unavailable_and_picks_the_session_up_once_it_is_back() {
    with_session(async |app, tmux| {
        let page = open(app, tmux).await;
        tmux.run(&["kill-server"]);
        page.text("The agent's terminal session is not running").appears().await;
        tmux.start_session("agent restarted");
        screen(&page).text("agent restarted").appears().await;
        assert_eq!(page.all(Role::Status).count().await, 0);
    });
}
