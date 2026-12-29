use std::time::Duration;

use anyhow::{Context, Result, anyhow};
use serde::Serialize;
use serde_json::json;
use tiny_http::{Header, Method, Request, Response, Server};

use super::code_status::build_code_status;
use super::env_non_empty;
use super::instance_status::{instance_status_path, read_instance_status};

const DEFAULT_PORT: &str = "8081";
const RELISTEN_DELAY: Duration = Duration::from_millis(100);

pub fn serve() -> Result<()> {
    let port = env_non_empty("CRC_METADATA_PORT").unwrap_or_else(|| DEFAULT_PORT.to_owned());
    let port: u16 = port.parse().with_context(|| format!("CRC_METADATA_PORT is not a port: '{port}'"))?;
    let mut server = listen(port)?;
    let port = server.server_addr().to_ip().context("the metadata server is not listening on an IP address")?.port();
    println!("Container metadata server listening on port {port}");
    loop {
        match server.recv() {
            Ok(request) => {
                std::thread::spawn(move || {
                    if let Err(error) = respond(request) {
                        eprintln!("metadata request failed: {error}");
                    }
                });
            }
            Err(error) => {
                eprintln!("could not accept a metadata connection, listening again: {error}");
                std::thread::sleep(RELISTEN_DELAY);
                server = listen(port)?;
            }
        }
    }
}

fn listen(port: u16) -> Result<Server> {
    Server::http(("0.0.0.0", port)).map_err(|error| anyhow!("could not listen on port {port}: {error}"))
}

fn respond(request: Request) -> std::io::Result<()> {
    let (status, body) = match (request.method(), request.url()) {
        (Method::Get, "/api/code-status") => json_or_error(build_code_status(), "Failed to build code status metadata"),
        (Method::Get, "/api/instance-status") => {
            json_or_error(read_instance_status(&instance_status_path()), "Failed to read instance status")
        }
        _ => (404, error_body("Not found")),
    };
    let content_type = Header::from_bytes("Content-Type", "application/json").expect("a valid header");
    request.respond(Response::from_string(body).with_status_code(status).with_header(content_type))
}

fn json_or_error<T: Serialize>(result: Result<T>, failure: &str) -> (u16, String) {
    match result.and_then(|value| Ok(serde_json::to_string(&value)?)) {
        Ok(body) => (200, body),
        Err(error) => (500, error_body(&format!("{failure}: {error:#}"))),
    }
}

fn error_body(message: &str) -> String {
    json!({ "error": message }).to_string()
}
