use std::io::{ErrorKind, Read, Write};
use std::net::{Shutdown, TcpListener, TcpStream};
use std::time::{Duration, Instant};

use anyhow::{Context, Result};
use serde::Serialize;
use serde_json::json;

use super::code_status::build_code_status;
use super::env_non_empty;
use super::instance_status::{instance_status_path, read_instance_status};

const DEFAULT_PORT: &str = "8081";
const HEADERS_TIMEOUT: Duration = Duration::from_secs(60);
const WRITE_TIMEOUT: Duration = Duration::from_secs(60);
const DRAIN_TIMEOUT: Duration = Duration::from_secs(2);
const ACCEPT_RETRY_DELAY: Duration = Duration::from_millis(100);
const MAX_HEADER_BYTES: usize = 16 * 1024;

struct Response {
    status: &'static str,
    body: String,
}

pub fn serve() -> Result<()> {
    let port = env_non_empty("CRC_METADATA_PORT").unwrap_or_else(|| DEFAULT_PORT.to_owned());
    let port: u16 = port.parse().with_context(|| format!("CRC_METADATA_PORT is not a port: '{port}'"))?;
    let listener = TcpListener::bind(("0.0.0.0", port)).with_context(|| format!("could not listen on port {port}"))?;
    println!("Container metadata server listening on port {}", listener.local_addr()?.port());
    loop {
        match listener.accept() {
            Ok((stream, _)) => {
                std::thread::spawn(move || {
                    if let Err(error) = handle(stream) {
                        eprintln!("metadata request failed: {error}");
                    }
                });
            }
            Err(error) => {
                eprintln!("could not accept a metadata connection: {error}");
                std::thread::sleep(ACCEPT_RETRY_DELAY);
            }
        }
    }
}

fn handle(mut stream: TcpStream) -> std::io::Result<()> {
    let response = match read_head(&mut stream)? {
        Head::Closed => return Ok(()),
        Head::TimedOut => Response { status: "408 Request Timeout", body: String::new() },
        Head::TooLarge => Response { status: "431 Request Header Fields Too Large", body: String::new() },
        Head::Complete(head) => respond(&head),
    };
    let Response { status, body } = response;
    let date = chrono::Utc::now().format("%a, %d %b %Y %H:%M:%S GMT");
    let head = format!(
        "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nDate: {date}\r\nConnection: close\r\n\r\n",
        body.len()
    );
    stream.set_write_timeout(Some(WRITE_TIMEOUT))?;
    stream.write_all(head.as_bytes())?;
    stream.write_all(body.as_bytes())?;
    drain(&mut stream)
}

enum Head {
    Complete(String),
    Closed,
    TimedOut,
    TooLarge,
}

fn read_head(stream: &mut TcpStream) -> std::io::Result<Head> {
    let deadline = Instant::now() + HEADERS_TIMEOUT;
    let mut received = Vec::new();
    let mut chunk = [0; 4096];
    loop {
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return Ok(Head::TimedOut);
        }
        stream.set_read_timeout(Some(remaining))?;
        let count = match stream.read(&mut chunk) {
            Ok(0) => return Ok(Head::Closed),
            Ok(count) => count,
            Err(error) if matches!(error.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut) => {
                return Ok(Head::TimedOut);
            }
            Err(error) if error.kind() == ErrorKind::Interrupted => continue,
            Err(error) if error.kind() == ErrorKind::ConnectionReset => return Ok(Head::Closed),
            Err(error) => return Err(error),
        };
        received.extend_from_slice(&chunk[..count]);
        if let Some(end) = received.windows(4).position(|window| window == b"\r\n\r\n") {
            return Ok(Head::Complete(String::from_utf8_lossy(&received[..end]).into_owned()));
        }
        if received.len() > MAX_HEADER_BYTES {
            return Ok(Head::TooLarge);
        }
    }
}

fn drain(stream: &mut TcpStream) -> std::io::Result<()> {
    stream.shutdown(Shutdown::Write)?;
    let deadline = Instant::now() + DRAIN_TIMEOUT;
    let mut discarded = [0; 4096];
    loop {
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return Ok(());
        }
        stream.set_read_timeout(Some(remaining))?;
        if !matches!(stream.read(&mut discarded), Ok(count) if count > 0) {
            return Ok(());
        }
    }
}

fn respond(head: &str) -> Response {
    let request_line = head.lines().next().unwrap_or_default();
    let parts: Vec<&str> = request_line.split(' ').collect();
    match parts.as_slice() {
        ["GET", "/api/code-status", version] if is_http(version) => {
            json_or_error(build_code_status(), "Failed to build code status metadata")
        }
        ["GET", "/api/instance-status", version] if is_http(version) => {
            json_or_error(read_instance_status(&instance_status_path()), "Failed to read instance status")
        }
        ["HEAD", _, version] if is_http(version) => Response { status: "404 Not Found", body: String::new() },
        [_, _, version] if is_http(version) => error_response("404 Not Found", "Not found"),
        _ => Response { status: "400 Bad Request", body: String::new() },
    }
}

fn is_http(version: &str) -> bool {
    version.starts_with("HTTP/1.")
}

fn json_or_error<T: Serialize>(result: Result<T>, failure: &str) -> Response {
    match result.and_then(|value| Ok(serde_json::to_string(&value)?)) {
        Ok(body) => Response { status: "200 OK", body },
        Err(error) => error_response("500 Internal Server Error", &format!("{failure}: {error:#}")),
    }
}

fn error_response(status: &'static str, message: &str) -> Response {
    Response { status, body: json!({ "error": message }).to_string() }
}
