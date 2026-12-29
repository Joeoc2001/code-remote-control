mod background_tasks;
mod code_status;
mod git_hygiene;
mod harness;
mod http;
mod instance_status;
mod is_material;
mod task_description;
mod text;

use std::io::{Read, Write};
use std::path::PathBuf;
use std::process::ExitCode;

use anyhow::{Context, Result, bail};

const USAGE: &str = "usage: crc-agent serve | crc-agent hook <instance-status <state> | task-description | git-hygiene> [--harness <harness>] [--event <event>]";
const DEFAULT_RUN_DIR: &str = "/run";

pub fn run(args: &[String]) -> ExitCode {
    match dispatch(args) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("crc-agent: {error:#}");
            ExitCode::FAILURE
        }
    }
}

fn dispatch(args: &[String]) -> Result<()> {
    let words: Vec<&str> = args.iter().map(String::as_str).collect();
    match words.as_slice() {
        ["serve"] => http::serve(),
        ["hook", "instance-status", rest @ ..] => instance_status::run_hook(rest),
        ["hook", "task-description", rest @ ..] => task_description::run_hook(rest),
        ["hook", "git-hygiene", rest @ ..] => git_hygiene::run_hook(rest),
        _ => bail!("{USAGE}"),
    }
}

fn env_non_empty(name: &str) -> Option<String> {
    std::env::var(name).ok().filter(|value| !value.is_empty())
}

fn run_dir() -> PathBuf {
    PathBuf::from(env_non_empty("CRC_RUN_DIR").unwrap_or_else(|| DEFAULT_RUN_DIR.to_owned()))
}

fn read_stdin() -> Result<String> {
    let mut bytes = Vec::new();
    std::io::stdin().read_to_end(&mut bytes).context("could not read the hook payload from stdin")?;
    Ok(String::from_utf8_lossy(&bytes).into_owned())
}

fn write_stdout(text: &str) -> Result<()> {
    let mut stdout = std::io::stdout();
    stdout.write_all(text.as_bytes()).and_then(|()| stdout.flush()).context("could not write the hook reply to stdout")
}
