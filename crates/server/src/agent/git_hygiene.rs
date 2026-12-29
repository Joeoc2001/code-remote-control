use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use anyhow::{Context, Result};
use crc_protocol::metadata::{InstanceState, PendingTask, PendingTaskKind};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};

use super::background_tasks::{BackgroundTask, read_pending_background_tasks};
use super::harness::{Harness, HookPayload};
use super::instance_status::{instance_status_path, write_instance_status};
use super::text::{js_trim, parse_json, write_file};
use super::{env_non_empty, read_stdin, run_dir, write_stdout};

const POLL_INTERVAL: Duration = Duration::from_secs(60);
const DEFAULT_WATCH_TIMEOUT_MS: u64 = 1_200_000;
const DEFAULT_WORKSPACE_DIR: &str = "/workspace";

enum Outcome {
    Finished,
    WaitForUser,
    AwaitBackground(Vec<PendingTask>),
    Block(String),
}

struct GitHygiene {
    harness: Harness,
    workspace: PathBuf,
    run_dir: PathBuf,
    status_path: PathBuf,
    watch_timeout: Duration,
}

struct GitState {
    has_uncommitted_changes: bool,
    has_unpushed_commits: bool,
    upstream: String,
    ahead_count: u64,
    branch: String,
    head_sha: String,
}

#[derive(Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Fingerprint {
    #[serde(skip_serializing_if = "Option::is_none")]
    watched_head: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    dirty_key: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    shells_key: Option<String>,
}

#[derive(Deserialize)]
struct GithubPr {
    url: String,
    state: String,
}

#[derive(Deserialize)]
struct GithubCheck {
    bucket: Option<String>,
}

#[derive(Default)]
struct GithubChecks {
    fail: usize,
    cancel: usize,
    pending: usize,
}

#[derive(Deserialize)]
struct GitlabMr {
    web_url: String,
}

#[derive(Deserialize)]
struct GitlabPipeline {
    status: String,
    sha: Option<String>,
}

pub fn run_hook(args: &[&str]) -> Result<()> {
    let harness = Harness::from_args(args)?;
    let status_path = instance_status_path();
    end_turn(harness, &status_path).or_else(|error| {
        write_instance_status(&status_path, InstanceState::Finished, None)?;
        Err(error.context("git-hygiene hook failed"))
    })
}

fn end_turn(harness: Harness, status_path: &Path) -> Result<()> {
    let watch_timeout_ms = match env_non_empty("CRC_CI_WATCH_TIMEOUT_MS") {
        None => DEFAULT_WATCH_TIMEOUT_MS,
        Some(raw) => raw.parse().with_context(|| format!("CRC_CI_WATCH_TIMEOUT_MS is not a number: '{raw}'"))?,
    };
    let hygiene = GitHygiene {
        harness,
        workspace: env_non_empty("CRC_WORKSPACE_DIR").unwrap_or_else(|| DEFAULT_WORKSPACE_DIR.to_owned()).into(),
        run_dir: run_dir(),
        status_path: status_path.to_owned(),
        watch_timeout: Duration::from_millis(watch_timeout_ms),
    };
    let payload = read_payload(harness, &read_stdin()?)?;
    let outcome = hygiene.judge(&payload)?;
    hygiene.apply(outcome)
}

fn read_payload(harness: Harness, text: &str) -> Result<HookPayload> {
    match harness.read_payload(text) {
        Ok(payload) => Ok(payload),
        Err(error) if error.is_data() => Err(error).context("the hook payload is malformed"),
        Err(_) => Ok(harness.empty_payload()),
    }
}

impl GitHygiene {
    fn apply(&self, outcome: Outcome) -> Result<()> {
        let (state, pending_tasks, reply) = match outcome {
            Outcome::Finished => (InstanceState::Finished, None, self.harness.stop_allowed_reply().to_owned()),
            Outcome::WaitForUser => (InstanceState::Waiting, None, self.harness.stop_allowed_reply().to_owned()),
            Outcome::AwaitBackground(tasks) => {
                let ids: Vec<&str> = tasks.iter().map(|task| task.id.as_str()).collect();
                eprintln!("git-hygiene hook: waiting on background tasks {}", ids.join(", "));
                (InstanceState::AwaitingBackground, Some(tasks), self.harness.stop_allowed_reply().to_owned())
            }
            Outcome::Block(reason) => (InstanceState::Working, None, self.harness.stop_blocked_reply(&reason)),
        };
        write_instance_status(&self.status_path, state, pending_tasks.as_deref())?;
        write_stdout(&reply)
    }

    fn judge(&self, payload: &HookPayload) -> Result<Outcome> {
        if payload.cancelled_by_user {
            return Ok(Outcome::WaitForUser);
        }

        let pending_tasks = match self.harness {
            Harness::Claude => read_pending_background_tasks(payload.transcript_path.as_deref(), &self.run_dir)?,
            Harness::Antigravity => Vec::new(),
        };
        let background_busy = !pending_tasks.is_empty() || payload.background_busy;
        let state = self.git_state()?;
        let fingerprint_path = self.fingerprint_path(payload.session_id.as_deref());
        let fingerprint = read_fingerprint(&fingerprint_path);

        let dirty_key = state.as_ref().and_then(GitState::dirty_key);
        if let (Some(state), Some(_)) = (&state, &dirty_key)
            && (!payload.continued_by_stop_hook || fingerprint.dirty_key != dirty_key)
        {
            write_fingerprint(&fingerprint_path, &Fingerprint { dirty_key, ..Fingerprint::default() })?;
            return Ok(Outcome::Block(state.dirty_reminder(background_busy)));
        }
        let is_dirty = dirty_key.is_some();

        let shells: Vec<&BackgroundTask> =
            pending_tasks.iter().filter(|task| task.kind == PendingTaskKind::Shell).collect();
        if !shells.is_empty() {
            let mut ids: Vec<&str> = shells.iter().map(|task| task.id.as_str()).collect();
            ids.sort_unstable();
            let shells_key = Some(ids.join(","));
            if !payload.continued_by_stop_hook || fingerprint.shells_key != shells_key {
                let watched_head = fingerprint.watched_head;
                write_fingerprint(&fingerprint_path, &Fingerprint { watched_head, dirty_key, shells_key })?;
                return Ok(Outcome::Block(running_shells_reminder(&shells)));
            }
        }

        if background_busy {
            return Ok(Outcome::AwaitBackground(pending_tasks.iter().map(BackgroundTask::pending).collect()));
        }
        let Some(state) = state.filter(|state| !is_dirty && state.branch != "HEAD") else {
            return Ok(Outcome::Finished);
        };
        if fingerprint.watched_head.as_ref() == Some(&state.head_sha) {
            return Ok(Outcome::Finished);
        }

        write_instance_status(&self.status_path, InstanceState::Working, None)?;
        let failure = self.watch_ci(&state)?;
        let watched = Fingerprint { watched_head: Some(state.head_sha), ..Fingerprint::default() };
        write_fingerprint(&fingerprint_path, &watched)?;
        Ok(failure.map_or(Outcome::Finished, Outcome::Block))
    }

    fn run(&self, command: &str, args: &[&str]) -> String {
        let output = Command::new(command).args(args).current_dir(&self.workspace).stdin(Stdio::null()).output();
        output.map_or_else(|_| String::new(), |output| js_trim(&String::from_utf8_lossy(&output.stdout)).to_owned())
    }

    fn run_json<T: DeserializeOwned>(&self, command: &str, args: &[&str]) -> Option<T> {
        parse_json(&self.run(command, args)).ok()
    }

    fn git_state(&self) -> Result<Option<GitState>> {
        if self.run("git", &["rev-parse", "--is-inside-work-tree"]) != "true" {
            return Ok(None);
        }

        let has_uncommitted_changes = !self.run("git", &["status", "--porcelain"]).is_empty();
        let branch = self.run("git", &["rev-parse", "--abbrev-ref", "HEAD"]);
        let head_sha = self.run("git", &["rev-parse", "HEAD"]);
        if branch.is_empty() || head_sha.is_empty() {
            return Ok(None);
        }

        let upstream = self.run("git", &["rev-parse", "--abbrev-ref", "--symbolic-full-name", "@{upstream}"]);
        let (has_unpushed_commits, ahead_count) = if upstream.is_empty() {
            let unpushed = self.run("git", &["log", "HEAD", "--not", "--remotes", "--max-count=1", "--format=%H"]);
            (!unpushed.is_empty(), 0)
        } else {
            let ahead = self.run("git", &["rev-list", "--count", &format!("{upstream}..HEAD")]);
            let ahead: u64 = match ahead.as_str() {
                "" => 0,
                count => count.parse().with_context(|| format!("git counted '{count}' commits ahead"))?,
            };
            (ahead > 0, ahead)
        };
        Ok(Some(GitState { has_uncommitted_changes, has_unpushed_commits, upstream, ahead_count, branch, head_sha }))
    }

    fn fingerprint_path(&self, session_id: Option<&str>) -> PathBuf {
        let safe_id: String = session_id
            .filter(|id| !id.is_empty())
            .unwrap_or("default")
            .chars()
            .map(|c| if c.is_ascii_alphanumeric() || c == '_' || c == '-' { c } else { '-' })
            .collect();
        self.run_dir.join(format!("crc-git-hygiene-{safe_id}.json"))
    }

    fn poll<T>(&self, mut fetch: impl FnMut() -> Option<T>, is_settled: impl Fn(&T) -> bool) -> Option<T> {
        let deadline = Instant::now() + self.watch_timeout;
        let mut latest = None;
        while Instant::now() < deadline {
            latest = fetch();
            if latest.as_ref().is_some_and(&is_settled) {
                break;
            }
            std::thread::sleep(POLL_INTERVAL.min(deadline.saturating_duration_since(Instant::now())));
        }
        latest
    }

    fn watch_ci(&self, state: &GitState) -> Result<Option<String>> {
        let pr: Option<GithubPr> =
            self.run_json("gh", &["pr", "view", &state.branch, "--json", "number,url,title,state"]);
        if let Some(pr) = pr.filter(|pr| pr.state == "OPEN") {
            return Ok(self.watch_github(&state.branch, &pr));
        }
        Ok(self.watch_gitlab(state))
    }

    fn watch_github(&self, branch: &str, pr: &GithubPr) -> Option<String> {
        let checks = self.poll(
            || self.run_json("gh", &["pr", "checks", branch, "--json", "bucket,name,state,link"]).map(summarise_checks),
            |checks| checks.pending == 0 && checks.cancel == 0,
        )?;
        (checks.fail > 0).then(|| {
            format!(
                "PR checks finished with failures for {} (fail: {}, cancel: {}, pending: {}). Please investigate the failing checks, fix the issues, then commit and push the changes.",
                pr.url, checks.fail, checks.cancel, checks.pending
            )
        })
    }

    fn watch_gitlab(&self, state: &GitState) -> Option<String> {
        let branch = encode_uri_component(&state.branch);
        let merge_requests = format!("projects/:id/merge_requests?state=opened&source_branch={branch}&per_page=1");
        let mr = self.run_json::<Vec<GitlabMr>>("glab", &["api", &merge_requests])?.into_iter().next()?;

        let sha = encode_uri_component(&state.head_sha);
        let pipelines = format!("projects/:id/pipelines?ref={branch}&sha={sha}&per_page=1");
        let pipeline = self.poll(
            || self.run_json::<Vec<GitlabPipeline>>("glab", &["api", &pipelines])?.into_iter().next(),
            |pipeline| pipeline.sha.as_ref() == Some(&state.head_sha) && is_gitlab_terminal(&pipeline.status),
        )?;
        (pipeline.status == "failed").then(|| {
            format!(
                "MR pipeline finished with status 'failed' for {}. Please investigate the pipeline failure, fix the issues, then commit and push the changes.",
                mr.web_url
            )
        })
    }
}

impl GitState {
    fn dirty_key(&self) -> Option<String> {
        (self.has_uncommitted_changes || self.has_unpushed_commits).then(|| {
            let GitState { has_uncommitted_changes, has_unpushed_commits, upstream, ahead_count, .. } = self;
            format!("{has_uncommitted_changes}:{has_unpushed_commits}:{upstream}:{ahead_count}")
        })
    }

    fn dirty_reminder(&self, background_busy: bool) -> String {
        let reminder = match (self.has_uncommitted_changes, self.has_unpushed_commits) {
            (true, true) => {
                "You have uncommitted and unpushed local changes; commit your outstanding workspace changes, push your local commits to remote, then open a PR or MR."
            }
            (true, false) => {
                "You have uncommitted local changes; commit your outstanding workspace changes, then push to remote and open a PR or MR."
            }
            (false, _) => "You have unpushed local commits; push your local commits to remote, then open a PR or MR.",
        };
        if !background_busy {
            return reminder.to_owned();
        }
        format!(
            "{reminder} If background tasks that are still running will make these changes themselves, end your turn again to wait for them."
        )
    }
}

fn read_fingerprint(path: &Path) -> Fingerprint {
    std::fs::read_to_string(path).ok().and_then(|raw| parse_json(&raw).ok()).unwrap_or_default()
}

fn write_fingerprint(path: &Path, fingerprint: &Fingerprint) -> Result<()> {
    write_file(path, &serde_json::to_string(fingerprint)?)
}

fn summarise_checks(checks: Vec<GithubCheck>) -> GithubChecks {
    let count = |bucket: &str| checks.iter().filter(|check| check.bucket.as_deref() == Some(bucket)).count();
    GithubChecks { fail: count("fail"), cancel: count("cancel"), pending: count("pending") }
}

fn is_gitlab_terminal(status: &str) -> bool {
    matches!(status, "success" | "passed" | "failed" | "canceled" | "cancelled" | "skipped" | "manual")
}

fn encode_uri_component(text: &str) -> String {
    text.bytes()
        .map(|byte| match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' => char::from(byte).to_string(),
            b'-' | b'_' | b'.' | b'!' | b'~' | b'*' | b'\'' | b'(' | b')' => char::from(byte).to_string(),
            _ => format!("%{byte:02X}"),
        })
        .collect()
}

fn describe_shell(task: &BackgroundTask) -> String {
    let command = task.command.as_deref().unwrap_or("(command unknown)");
    if task.label == command {
        format!("- {}: {command}", task.id)
    } else {
        format!("- {}: {command} ({})", task.id, task.label)
    }
}

fn running_shells_reminder(shells: &[&BackgroundTask]) -> String {
    let mut lines = vec!["You are ending your turn while these background shells are still running:".to_owned()];
    lines.extend(shells.iter().map(|shell| describe_shell(shell)));
    lines.push(
        "Shells that never exit never notify you, and they keep this container marked as waiting on background tasks."
            .to_owned(),
    );
    lines.push("Stop each shell you are no longer waiting on. If you really are waiting for them to finish, end your turn again.".to_owned());
    lines.join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn encodes_a_branch_name_as_encode_uri_component_does() {
        assert_eq!(encode_uri_component("feat/ü a&b(1)"), "feat%2F%C3%BC%20a%26b(1)");
    }
}
