use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpStream;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use serde_json::Value;
use tempfile::TempDir;

pub mod git;
pub mod session;
pub mod transcript;

pub const CRC_AGENT: &str = env!("CARGO_BIN_EXE_crc-agent");
pub const INSTANCE_STATES: [&str; 4] = ["working", "waiting", "awaiting-background", "finished"];

const COMMAND_LIMIT_SECONDS: &str = "60";
const WAIT_LIMIT: Duration = Duration::from_secs(10);

pub fn repo_path(path: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..").join(path)
}

pub fn repo_file(path: &str) -> String {
    std::fs::read_to_string(repo_path(path)).unwrap_or_else(|error| panic!("{path}: {error}"))
}

pub fn system_path() -> String {
    std::env::var("PATH").unwrap()
}

pub fn wait_until(what: &str, mut condition: impl FnMut() -> bool) {
    let deadline = Instant::now() + WAIT_LIMIT;
    while !condition() {
        assert!(Instant::now() < deadline, "timed out waiting for {what}");
        std::thread::sleep(Duration::from_millis(20));
    }
}

#[derive(Debug)]
pub struct Finished {
    pub status: i32,
    pub stdout: String,
    pub stderr: String,
}

impl Finished {
    pub fn succeeded(self) -> Self {
        assert_eq!(self.status, 0, "{self:?}");
        self
    }

    pub fn failed_with(&self, message: &str) {
        assert_ne!(self.status, 0, "{self:?}");
        assert!(self.stderr.contains(message), "{self:?} does not mention {message:?}");
    }
}

pub fn run(program: &str, args: &[&str], env: &[(&str, String)], input: &str) -> Finished {
    let mut child = Command::new("timeout")
        .args([COMMAND_LIMIT_SECONDS, program])
        .args(args)
        .env_clear()
        .env("PATH", system_path())
        .envs(env.iter().map(|(name, value)| (name, value)))
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child.stdin.take().unwrap().write_all(input.as_bytes()).unwrap();
    let output = child.wait_with_output().unwrap();
    Finished {
        status: output.status.code().unwrap(),
        stdout: String::from_utf8(output.stdout).unwrap(),
        stderr: String::from_utf8(output.stderr).unwrap(),
    }
}

pub fn agent_hook(args: &[&str], env: &[(&str, String)], payload: &str) -> Finished {
    run(CRC_AGENT, &[&["hook"], args].concat(), env, payload)
}

pub fn write_stub(directory: &Path, name: &str, body: &str) {
    let file = directory.join(name);
    let write = r#"cat > "$0" && chmod 755 "$0""#;
    run("bash", &["-c", write, file.to_str().unwrap()], &[], body).succeeded();
}

pub struct Sandbox(TempDir);

impl Sandbox {
    pub fn new() -> Self {
        Self(tempfile::tempdir().unwrap())
    }

    pub fn root(&self) -> &Path {
        self.0.path()
    }

    pub fn path(&self, name: &str) -> PathBuf {
        self.root().join(name)
    }

    pub fn text_path(&self, name: &str) -> String {
        self.path(name).to_str().unwrap().to_string()
    }

    pub fn write(&self, name: &str, content: impl AsRef<[u8]>) {
        std::fs::write(self.path(name), content).unwrap();
    }

    pub fn read(&self, name: &str) -> Option<String> {
        let file = self.path(name);
        file.exists().then(|| std::fs::read_to_string(file).unwrap())
    }

    pub fn status_env(&self) -> (&'static str, String) {
        ("CRC_INSTANCE_STATUS_PATH", self.text_path("crc-instance-status.json"))
    }

    pub fn status(&self) -> Option<Value> {
        self.read("crc-instance-status.json").map(|status| serde_json::from_str(&status).unwrap())
    }

    pub fn write_status(&self, status: &Value) {
        self.write("crc-instance-status.json", status.to_string());
    }

    pub fn hook_status(&self, state: &str) {
        agent_hook(&["instance-status", state], &[self.status_env()], "{}").succeeded();
    }

    pub fn description(&self) -> Option<String> {
        self.read("crc-current-task-description")
    }
}

pub struct Running(Child);

impl Running {
    pub fn holding_open(file: &Path) -> Self {
        let child = Command::new("sh")
            .args(["-c", "exec sleep 60 >> \"$0\" 2>&1"])
            .arg(file)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        let running = Self(child);
        wait_until("the background process to open its output file", || running.holds(file));
        running
    }

    fn holds(&self, file: &Path) -> bool {
        let Ok(descriptors) = std::fs::read_dir(format!("/proc/{}/fd", self.0.id())) else { return false };
        file.exists()
            && descriptors
                .filter_map(|entry| std::fs::read_link(entry.ok()?.path()).ok())
                .any(|open| open == file.canonicalize().unwrap())
    }
}

impl Drop for Running {
    fn drop(&mut self) {
        self.0.kill().unwrap();
        self.0.wait().unwrap();
    }
}

pub struct MetadataServer {
    child: Child,
    pub port: u16,
}

#[derive(Debug)]
pub struct Response {
    pub status: u16,
    pub content_type: String,
    pub body: Value,
}

impl MetadataServer {
    pub fn start(sandbox: &Sandbox) -> Self {
        let mut child = Command::new(CRC_AGENT)
            .arg("serve")
            .env_clear()
            .envs([("PATH", system_path()), ("CRC_METADATA_PORT", "0".into()), sandbox.status_env()])
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let mut line = String::new();
        BufReader::new(child.stdout.take().unwrap()).read_line(&mut line).unwrap();
        let port = line.trim_end().strip_prefix("Container metadata server listening on port ").unwrap();
        Self { child, port: port.parse().unwrap() }
    }

    pub fn connect(&self) -> TcpStream {
        let stream = TcpStream::connect(("127.0.0.1", self.port)).unwrap();
        stream.set_read_timeout(Some(WAIT_LIMIT)).unwrap();
        stream
    }

    pub fn request(&self, method: &str, path: &str, body: &str) -> Response {
        let mut stream = self.connect();
        let length = body.len();
        let request = format!(
            "{method} {path} HTTP/1.1\r\nHost: x\r\nConnection: close\r\nContent-Length: {length}\r\n\r\n{body}"
        );
        stream.write_all(request.as_bytes()).unwrap();
        let mut answer = String::new();
        stream.read_to_string(&mut answer).unwrap();
        let (head, body) = answer.split_once("\r\n\r\n").unwrap();
        let content_type = head
            .lines()
            .filter_map(|line| line.split_once(": "))
            .find_map(|(name, value)| name.eq_ignore_ascii_case("content-type").then(|| value.to_string()));
        Response {
            status: head.split(' ').nth(1).unwrap().parse().unwrap(),
            content_type: content_type.unwrap(),
            body: serde_json::from_str(body).unwrap(),
        }
    }

    pub fn instance_status(&self) -> Result<Value, String> {
        let response = self.request("GET", "/api/instance-status", "");
        assert_eq!(response.content_type, "application/json");
        match response.status {
            200 => Ok(response.body),
            500 => Err(response.body["error"].as_str().unwrap().to_string()),
            _ => panic!("{response:?}"),
        }
    }
}

impl Drop for MetadataServer {
    fn drop(&mut self) {
        self.child.kill().unwrap();
        self.child.wait().unwrap();
    }
}
