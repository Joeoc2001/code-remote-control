use std::collections::HashMap;
use std::io::{PipeWriter, Write};
use std::process::Stdio;
use std::sync::Arc;
use std::time::Duration;

use bollard::Docker;
use indexmap::IndexMap;
use parking_lot::Mutex;
use serde_json::{Value, json};
use tempfile::TempDir;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::net::{UnixListener, UnixStream};
use tokio::process::{Child, Command};
use tokio::sync::oneshot;
use tokio::task::JoinSet;

const PTY_EXEC: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/src/testing/pty-exec.py");
const PTY_EXEC_WITH_CONTROL_ON_FD_3: &str = r#"exec 3<&2 2>/dev/null; exec python3 "$@""#;
pub const CREATED_AT: &str = "2026-01-01T00:00:00.123456789Z";
pub const CREATED_SECONDS: i64 = 1_767_225_600;

pub struct Request {
    pub method: String,
    pub target: String,
    pub body: Vec<u8>,
    pub upgrade: bool,
}

pub async fn read_request(stream: &mut (impl AsyncRead + Unpin)) -> Request {
    let mut head = Vec::new();
    while !head.ends_with(b"\r\n\r\n") {
        head.push(stream.read_u8().await.unwrap());
    }
    let head = String::from_utf8(head).unwrap();
    let mut lines = head.split("\r\n");
    let mut request_line = lines.next().unwrap().split(' ');
    let headers: HashMap<String, &str> =
        lines.filter_map(|line| line.split_once(": ")).map(|(name, value)| (name.to_lowercase(), value)).collect();
    let length = headers.get("content-length").map_or(0, |length| length.parse().unwrap());
    let mut body = vec![0; length];
    stream.read_exact(&mut body).await.unwrap();
    Request {
        method: request_line.next().unwrap().to_string(),
        target: request_line.next().unwrap().to_string(),
        body,
        upgrade: headers.contains_key("upgrade"),
    }
}

pub async fn respond(stream: &mut (impl AsyncWrite + Unpin), status: u16, body: &str) {
    let length = if status == 204 || status == 304 {
        String::new()
    } else {
        format!("Content-Type: application/json\r\nContent-Length: {}\r\n", body.len())
    };
    let response = format!("HTTP/1.1 {status} Status\r\nConnection: close\r\n{length}\r\n{body}");
    let _ = stream.write_all(response.as_bytes()).await;
}

pub fn frame(stream_type: u8, content: impl AsRef<[u8]>) -> Vec<u8> {
    let content = content.as_ref();
    let length = (content.len() as u32).to_be_bytes();
    [&[stream_type, 0, 0, 0][..], &length, content].concat()
}

pub struct Exec {
    pub cmd: Vec<String>,
    env: Vec<String>,
    tty: bool,
    control: Option<PipeWriter>,
    pub exit_code: Option<i32>,
}

#[derive(Clone)]
pub struct FakeContainer {
    pub name: String,
    pub body: Value,
    pub status: String,
    pub health: Option<String>,
    pub archive: Vec<u8>,
}

#[derive(Clone)]
pub struct FakeImage {
    pub digest: String,
    pub labels: Value,
}

struct Fault {
    request: String,
    status: u16,
    message: String,
    released: Option<oneshot::Receiver<()>>,
}

#[derive(Default)]
pub struct World {
    pub requests: Vec<String>,
    pub execs: Vec<Exec>,
    pub containers: IndexMap<String, FakeContainer>,
    pub connected_networks: Vec<(String, Value)>,
    pub local_image: Option<FakeImage>,
    pub registry_image: Option<FakeImage>,
    pub pull_error: Option<String>,
    pub pull_goes_silent: bool,
    pub log_chunks: Vec<Vec<u8>>,
    pub logs_stay_open: bool,
    pub log_readers_gone: usize,
    faults: Vec<Fault>,
}

impl World {
    pub fn add_container(&mut self, id: &str, name: &str, labels: Value, status: &str) {
        let container = FakeContainer {
            name: name.into(),
            body: json!({ "Labels": labels }),
            status: status.into(),
            health: None,
            archive: Vec::new(),
        };
        self.containers.insert(id.into(), container);
    }

    pub fn fail_once(&mut self, request: &str, status: u16, message: &str) {
        self.faults.push(Fault { request: request.into(), status, message: message.into(), released: None });
    }

    pub fn fail_once_released(&mut self, request: &str, status: u16, message: &str) -> oneshot::Sender<()> {
        let (release, released) = oneshot::channel();
        self.faults.push(Fault { request: request.into(), status, message: message.into(), released: Some(released) });
        release
    }

    pub fn requested(&self, request: &str) -> usize {
        self.requests.iter().filter(|line| line.contains(request)).count()
    }
}

pub struct FakeDockerDaemon {
    pub docker: Docker,
    pub world: Arc<Mutex<World>>,
    pub directory: TempDir,
}

impl FakeDockerDaemon {
    pub fn start(exec_env: HashMap<String, String>) -> Self {
        let directory = tempfile::Builder::new().prefix("crc-docker-").tempdir().unwrap();
        let private_tmux = ("TMUX_TMPDIR".to_string(), directory.path().to_str().unwrap().to_string());
        let exec_env = HashMap::from_iter([private_tmux].into_iter().chain(exec_env));
        let socket = directory.path().join("docker.sock");
        let listener = UnixListener::bind(&socket).unwrap();
        let world = Arc::new(Mutex::new(World::default()));
        let connection = Connection { world: world.clone(), exec_env: Arc::new(exec_env) };
        tokio::spawn(async move {
            let mut connections = JoinSet::new();
            loop {
                let (stream, _) = listener.accept().await.unwrap();
                connections.spawn(connection.clone().serve(stream));
            }
        });
        let docker = Docker::connect_with_host(&format!("unix://{}", socket.display()))
            .unwrap()
            .with_timeout(Duration::from_secs(5));
        Self { docker, world, directory }
    }
}

#[derive(Clone)]
struct Connection {
    world: Arc<Mutex<World>>,
    exec_env: Arc<HashMap<String, String>>,
}

impl Connection {
    async fn serve(self, mut stream: UnixStream) {
        let request = read_request(&mut stream).await;
        let line = format!("{} {}", request.method, request.target);
        let fault = {
            let mut world = self.world.lock();
            world.requests.push(line.clone());
            let index = world.faults.iter().position(|fault| line.contains(&fault.request));
            index.map(|index| world.faults.remove(index))
        };
        if let Some(fault) = fault {
            if let Some(released) = fault.released {
                let _ = released.await;
            }
            return respond(&mut stream, fault.status, &json!({ "message": fault.message }).to_string()).await;
        }

        let url = url::Url::parse(&format!("http://docker{}", request.target)).unwrap();
        let query: HashMap<String, String> = url.query_pairs().into_owned().collect();
        let segments: Vec<&str> = url.path_segments().unwrap().collect();
        match (request.method.as_str(), segments.as_slice()) {
            ("GET", ["containers", _, "logs"]) => self.send_logs(stream).await,
            ("POST", ["images", "create"]) if self.world.lock().pull_goes_silent => send_silent_pull(stream).await,
            ("POST", ["exec", id, "start"]) => {
                assert!(request.upgrade);
                self.start_exec(id.parse().unwrap(), stream).await;
            }
            (method, segments) => {
                let (status, body) = self.answer(method, segments, &query, &request.body);
                respond(&mut stream, status, &body.to_string()).await;
            }
        }
    }

    fn answer(&self, method: &str, path: &[&str], query: &HashMap<String, String>, body: &[u8]) -> (u16, Value) {
        let mut world = self.world.lock();
        let world = &mut *world;
        let json_body = || serde_json::from_slice::<Value>(body).unwrap();
        let missing = |what: &str| (404, json!({ "message": format!("No such {what}") }));
        match (method, path) {
            ("GET", ["containers", "json"]) => {
                let filters: HashMap<String, Vec<String>> = serde_json::from_str(&query["filters"]).unwrap();
                let listed = world.containers.iter().filter(|(_, container)| {
                    filters.get("name").is_none_or(|names| container.name.contains(&names[0]))
                        && filters.get("label").is_none_or(|labels| !container.body["Labels"][&labels[0]].is_null())
                });
                (200, listed.map(|(id, container)| listing(id, container)).collect())
            }
            ("POST", ["containers", "create"]) => {
                let id = format!("{:064x}", world.containers.len() + 1);
                world.add_container(&id, &query["name"], Value::Null, "created");
                world.containers[&id].body = json_body();
                (201, json!({ "Id": id, "Warnings": [] }))
            }
            ("POST", ["containers", _, "exec"]) => {
                let config = json_body();
                let strings = |value: &Value| serde_json::from_value::<Option<Vec<String>>>(value.clone()).unwrap();
                world.execs.push(Exec {
                    cmd: strings(&config["Cmd"]).unwrap(),
                    env: strings(&config["Env"]).unwrap_or_default(),
                    tty: config["Tty"] == true,
                    control: None,
                    exit_code: None,
                });
                (201, json!({ "Id": (world.execs.len() - 1).to_string() }))
            }
            ("DELETE", ["containers", id]) => match world.containers.shift_remove(*id) {
                Some(_) => (204, Value::Null),
                None => missing("container"),
            },
            (_, ["containers", id, action]) => {
                let Some(container) = world.containers.get_mut(*id) else { return missing("container") };
                match (method, *action) {
                    ("GET", "json") => (200, inspection(id, container)),
                    ("PUT", "archive") => {
                        assert_eq!(query["path"], "/");
                        container.archive = body.to_vec();
                        (200, Value::Null)
                    }
                    ("POST", "start") => {
                        container.status = "running".into();
                        container.health = (!container.body["Healthcheck"].is_null()).then(|| "starting".into());
                        (204, Value::Null)
                    }
                    ("POST", "stop") if container.status == "running" => {
                        container.status = "exited".into();
                        (204, Value::Null)
                    }
                    ("POST", "stop") => (304, Value::Null),
                    _ => panic!("no fake for {method} {path:?}"),
                }
            }
            ("POST", ["networks", name, "connect"]) => {
                world.connected_networks.push((name.to_string(), json_body()));
                (200, Value::Null)
            }
            ("POST", ["images", "create"]) => match (&world.pull_error, &world.registry_image) {
                (Some(error), _) => (200, json!({ "error": error, "errorDetail": { "message": error } })),
                (None, Some(image)) => {
                    world.local_image = Some(image.clone());
                    (200, json!({ "status": "Pull complete" }))
                }
                (None, None) => (500, json!({ "message": "registry unreachable" })),
            },
            ("GET", ["images", .., "json"]) => match &world.local_image {
                Some(image) => (
                    200,
                    json!({ "RepoDigests": [format!("env@{}", image.digest)], "Config": { "Labels": image.labels } }),
                ),
                None => missing("image"),
            },
            ("GET", ["distribution", .., "json"]) => match &world.registry_image {
                Some(image) => (200, json!({ "Descriptor": { "digest": image.digest }, "Platforms": [] })),
                None => (500, json!({ "message": "registry unreachable" })),
            },
            ("GET", ["exec", id, "json"]) => {
                let exec = &world.execs[id.parse::<usize>().unwrap()];
                (200, json!({ "ExitCode": exec.exit_code }))
            }
            ("POST", ["exec", id, "resize"]) => {
                let control = world.execs[id.parse::<usize>().unwrap()].control.as_mut().unwrap();
                let _ = control.write_all(format!("{} {}\n", query["h"], query["w"]).as_bytes());
                (200, Value::Null)
            }
            _ => panic!("no fake for {method} {path:?}"),
        }
    }

    async fn send_logs(&self, mut stream: UnixStream) {
        let (chunks, stay_open) = {
            let world = self.world.lock();
            (world.log_chunks.clone(), world.logs_stay_open)
        };
        let head =
            "HTTP/1.1 200 OK\r\nConnection: close\r\nContent-Type: application/vnd.docker.multiplexed-stream\r\n\r\n";
        stream.write_all(head.as_bytes()).await.unwrap();
        for chunk in chunks {
            stream.write_all(&chunk).await.unwrap();
            tokio::task::yield_now().await;
        }
        if stay_open {
            assert_eq!(stream.read(&mut [0]).await.unwrap(), 0);
            self.world.lock().log_readers_gone += 1;
        }
    }

    fn spawn_exec(&self, id: usize) -> (Child, bool) {
        let mut world = self.world.lock();
        let exec = &mut world.execs[id];
        let mut command = if exec.tty {
            let (control_reader, control_writer) = std::io::pipe().unwrap();
            exec.control = Some(control_writer);
            let mut command = Command::new("sh");
            command.args(["-c", PTY_EXEC_WITH_CONTROL_ON_FD_3, "sh", PTY_EXEC]).args(&exec.cmd);
            command.stdin(Stdio::piped()).stderr(Stdio::from(control_reader));
            command
        } else {
            let mut command = Command::new(&exec.cmd[0]);
            command.args(&exec.cmd[1..]).stdin(Stdio::null()).stderr(Stdio::piped());
            command
        };
        let env = exec.env.iter().map(|entry| entry.split_once('=').unwrap());
        let child = command
            .env_clear()
            .envs(self.exec_env.iter())
            .envs(env)
            .stdout(Stdio::piped())
            .kill_on_drop(true)
            .spawn()
            .unwrap();
        (child, exec.tty)
    }

    async fn start_exec(&self, id: usize, stream: UnixStream) {
        let (mut child, tty) = self.spawn_exec(id);
        let (mut from_client, mut to_client) = stream.into_split();
        let content_type = if tty { "raw-stream" } else { "multiplexed-stream" };
        let head = format!(
            "HTTP/1.1 101 UPGRADED\r\nContent-Type: application/vnd.docker.{content_type}\r\nConnection: Upgrade\r\nUpgrade: tcp\r\n\r\n"
        );
        let _ = to_client.write_all(head.as_bytes()).await;
        let mut stdout = child.stdout.take().unwrap();
        if tty {
            let mut stdin = child.stdin.take().unwrap();
            let forward_input = async {
                let _ = tokio::io::copy(&mut from_client, &mut stdin).await;
                std::future::pending::<()>().await;
            };
            let forward_output = async {
                let mut buffer = [0; 65536];
                while let Ok(length @ 1..) = stdout.read(&mut buffer).await {
                    let _ = to_client.write_all(&buffer[..length]).await;
                }
            };
            tokio::select! {
                () = forward_input => {}
                () = forward_output => {}
            }
        } else {
            let mut stderr = child.stderr.take().unwrap();
            let (mut out, mut err) = (Vec::new(), Vec::new());
            let _ = tokio::join!(stdout.read_to_end(&mut out), stderr.read_to_end(&mut err));
            let _ = to_client.write_all(&[frame(1, out), frame(2, err)].concat()).await;
        }
        let status = child.wait().await.unwrap();
        self.world.lock().execs[id].exit_code = Some(status.code().unwrap_or(137));
    }
}

async fn send_silent_pull(mut stream: UnixStream) {
    let head = "HTTP/1.1 200 OK\r\nConnection: close\r\nContent-Type: application/json\r\n\r\n";
    stream.write_all(head.as_bytes()).await.unwrap();
    stream.write_all(b"{\"status\":\"Downloading\"}\r\n").await.unwrap();
    assert_eq!(stream.read(&mut [0]).await.unwrap(), 0);
}

fn listing(id: &str, container: &FakeContainer) -> Value {
    json!({
        "Id": id,
        "Names": [format!("/{}", container.name)],
        "Labels": container.body["Labels"],
        "State": container.status,
        "Created": CREATED_SECONDS,
        "Health": { "Status": container.health.as_deref().unwrap_or("none") },
    })
}

fn inspection(id: &str, container: &FakeContainer) -> Value {
    let mut state = json!({ "Running": container.status == "running", "Status": container.status });
    if let Some(health) = &container.health {
        state["Health"] = json!({ "Status": health });
    }
    json!({
        "Id": id,
        "Name": format!("/{}", container.name),
        "Created": CREATED_AT,
        "Config": { "Labels": container.body["Labels"] },
        "State": state,
    })
}
