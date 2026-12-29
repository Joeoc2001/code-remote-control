use std::io::IsTerminal;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use crc_protocol::metadata::{InstanceState, InstanceStatus, PendingTask};
use crc_protocol::time::{iso, parse_iso};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::harness::{Harness, option};
use super::text::{parse_json, read_optional, write_file};
use super::{env_non_empty, read_stdin, write_stdout};

const ACTIVITY_REFRESH_MS: i64 = 60_000;
const DEFAULT_INSTANCE_STATUS_PATH: &str = "/run/crc-instance-status.json";

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct WrittenStatus<'a> {
    state: InstanceState,
    #[serde(skip_serializing_if = "Option::is_none")]
    pending_tasks: Option<&'a [PendingTask]>,
    updated_at: String,
    last_activity_at: String,
}

pub fn instance_status_path() -> PathBuf {
    env_non_empty("CRC_INSTANCE_STATUS_PATH").unwrap_or_else(|| DEFAULT_INSTANCE_STATUS_PATH.to_owned()).into()
}

pub fn run_hook(args: &[&str]) -> Result<()> {
    let harness = Harness::from_args(args)?;
    let written = parse_state(args.first().copied().unwrap_or_default())
        .and_then(|state| write_instance_status(&instance_status_path(), state, None));
    if !std::io::stdin().is_terminal() {
        read_stdin()?;
    }
    written?;
    write_stdout(&harness.event_reply(option(args, "--event")))
}

fn parse_state(name: &str) -> Result<InstanceState> {
    match serde_json::from_value(name.into()) {
        Ok(state) => Ok(state),
        Err(_) => bail!("instance-status expects one of working, waiting, awaiting-background, finished, got '{name}'"),
    }
}

pub fn write_instance_status(path: &Path, state: InstanceState, pending_tasks: Option<&[PendingTask]>) -> Result<bool> {
    let now = chrono::Utc::now();
    let unchanged = current_instance_status(path)
        .filter(|current| current.state == state && current.pending_tasks.as_deref() == pending_tasks);
    let activity_is_fresh = unchanged
        .as_ref()
        .and_then(|current| parse_iso(current.last_activity_at.as_deref()?).ok())
        .is_some_and(|at| (now - at).num_milliseconds() < ACTIVITY_REFRESH_MS);
    if activity_is_fresh {
        return Ok(false);
    }

    let last_activity_at = iso(now);
    let updated_at = unchanged.and_then(|current| current.updated_at).unwrap_or_else(|| last_activity_at.clone());
    let status = WrittenStatus { state, pending_tasks, updated_at, last_activity_at };
    let mut staging = path.as_os_str().to_owned();
    staging.push(format!(".{}.tmp", std::process::id()));
    let staging = PathBuf::from(staging);
    write_file(&staging, &format!("{}\n", serde_json::to_string(&status)?))?;
    std::fs::rename(&staging, path)
        .with_context(|| format!("could not rename {} to {}", staging.display(), path.display()))?;
    Ok(true)
}

fn current_instance_status(path: &Path) -> Option<InstanceStatus> {
    parse_json(&std::fs::read_to_string(path).ok()?).ok()
}

pub fn read_instance_status(path: &Path) -> Result<InstanceStatus> {
    let Some(raw) = read_optional(path)? else {
        return Ok(InstanceStatus {
            state: InstanceState::Working,
            pending_tasks: None,
            updated_at: None,
            last_activity_at: None,
        });
    };
    let file = path.display();
    let parsed: Value = parse_json(&raw).with_context(|| format!("Instance status file {file} is not JSON"))?;
    let state = parsed.get("state").and_then(|state| InstanceState::deserialize(state).ok());
    let (Some(state), Some(updated_at)) = (state, parsed.get("updatedAt").and_then(Value::as_str)) else {
        bail!("Instance status file {file} is malformed");
    };
    let pending_tasks = match parsed.get("pendingTasks").map(Vec::<PendingTask>::deserialize).transpose() {
        Ok(tasks) => tasks,
        Err(_) => bail!("Instance status file {file} has a malformed pendingTasks list"),
    };
    let last_activity_at = match parsed.get("lastActivityAt") {
        None => updated_at,
        Some(Value::String(at)) => at,
        Some(_) => bail!("Instance status file {file} has a malformed lastActivityAt"),
    };
    Ok(InstanceStatus {
        state,
        pending_tasks,
        updated_at: Some(updated_at.to_owned()),
        last_activity_at: Some(last_activity_at.to_owned()),
    })
}

#[cfg(test)]
mod tests {
    use std::os::unix::fs::MetadataExt;

    use crc_protocol::metadata::PendingTaskKind;
    use serde_json::json;

    use super::*;

    const CHANGED_AT: &str = "2026-08-30T10:00:00.000Z";

    struct StatusFile {
        dir: tempfile::TempDir,
    }

    impl StatusFile {
        fn new() -> Self {
            StatusFile { dir: tempfile::tempdir().unwrap() }
        }

        fn path(&self) -> PathBuf {
            self.dir.path().join("crc-instance-status.json")
        }

        fn write(&self, state: InstanceState, tasks: Option<&[PendingTask]>) -> bool {
            write_instance_status(&self.path(), state, tasks).unwrap()
        }

        fn hold(&self, status: Value) {
            std::fs::write(self.path(), status.to_string()).unwrap();
        }

        fn json(&self) -> Value {
            serde_json::from_str(&std::fs::read_to_string(self.path()).unwrap()).unwrap()
        }

        fn keys(&self) -> Vec<String> {
            self.json().as_object().unwrap().keys().cloned().collect()
        }

        fn inode(&self) -> u64 {
            std::fs::metadata(self.path()).unwrap().ino()
        }
    }

    fn task(id: &str, kind: PendingTaskKind, label: &str) -> PendingTask {
        PendingTask { id: id.into(), kind, label: label.into() }
    }

    fn shell() -> PendingTask {
        task("bq17zaptz", PendingTaskKind::Shell, "Wait for CI")
    }

    fn agent() -> PendingTask {
        task("agent-a1b", PendingTaskKind::Agent, "Review the diff")
    }

    #[test]
    fn defaults_to_the_path_the_metadata_server_reads() {
        assert_eq!(DEFAULT_INSTANCE_STATUS_PATH, "/run/crc-instance-status.json");
    }

    #[test]
    fn adds_last_activity_at_to_a_status_file_written_before_it_existed_keeping_updated_at() {
        let file = StatusFile::new();
        file.hold(json!({ "state": "awaiting-background", "pendingTasks": [shell()], "updatedAt": CHANGED_AT }));

        assert!(file.write(InstanceState::AwaitingBackground, Some(&[shell()])));

        let status = file.json();
        assert_eq!(status["updatedAt"], CHANGED_AT);
        assert!(status["lastActivityAt"].is_string());
        assert_eq!(status["pendingTasks"], json!([shell()]));
    }

    #[test]
    fn records_which_background_tasks_the_agent_is_waiting_on() {
        let file = StatusFile::new();

        assert!(file.write(InstanceState::AwaitingBackground, Some(&[shell(), agent()])));

        assert_eq!(file.keys(), ["state", "pendingTasks", "updatedAt", "lastActivityAt"]);
        assert_eq!(file.json()["pendingTasks"], json!([shell(), agent()]));
    }

    #[test]
    fn skips_the_write_when_the_state_and_the_pending_tasks_both_match() {
        let file = StatusFile::new();
        file.write(InstanceState::AwaitingBackground, Some(&[shell()]));
        let inode = file.inode();

        assert!(!file.write(InstanceState::AwaitingBackground, Some(&[shell()])));
        assert_eq!(file.inode(), inode);
    }

    #[test]
    fn rewrites_the_file_when_only_the_pending_tasks_change() {
        let file = StatusFile::new();
        file.write(InstanceState::AwaitingBackground, Some(&[shell(), agent()]));

        assert!(file.write(InstanceState::AwaitingBackground, Some(&[agent()])));
        assert_eq!(file.json()["pendingTasks"], json!([agent()]));
    }

    #[test]
    fn drops_the_pending_tasks_once_the_state_moves_on() {
        let file = StatusFile::new();
        file.write(InstanceState::AwaitingBackground, Some(&[shell()]));

        assert!(file.write(InstanceState::Finished, None));
        assert_eq!(file.keys(), ["state", "updatedAt", "lastActivityAt"]);
    }

    #[test]
    fn round_trips_the_pending_tasks_the_hook_records() {
        let file = StatusFile::new();
        let tasks = [
            shell(),
            task("bmd7gpnov", PendingTaskKind::Monitor, "Watch the build log"),
            agent(),
            task("remote-7", PendingTaskKind::Remote, "Remote work"),
        ];
        file.write(InstanceState::AwaitingBackground, Some(&tasks));

        let status = read_instance_status(&file.path()).unwrap();
        assert_eq!(status.state, InstanceState::AwaitingBackground);
        assert_eq!(status.pending_tasks.as_deref(), Some(tasks.as_slice()));
    }
}
