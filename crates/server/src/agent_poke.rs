use anyhow::bail;

pub const AGENT_TMUX_SESSION: &str = "crc";

pub struct PokeCommands {
    pub type_message: Vec<String>,
    pub submit: Vec<String>,
}

pub fn build_poke_commands(session: &str, message: &str) -> anyhow::Result<PokeCommands> {
    if message.is_empty() || message.contains(['\r', '\n']) {
        bail!("A poke message must be a single non-empty line");
    }
    let send_keys = |keys: &[&str]| {
        ["tmux", "send-keys", "-t", session].iter().chain(keys).map(|part| part.to_string()).collect::<Vec<_>>()
    };
    Ok(PokeCommands { type_message: send_keys(&["-l", message]), submit: send_keys(&["Enter"]) })
}

#[cfg(test)]
mod tests {
    use std::path::Path;
    use std::process::Command;
    use std::time::{Duration, Instant};

    use crc_protocol::prompts::build_stall_poke_prompt;
    use crc_protocol::{PendingTask, PendingTaskKind};

    use super::*;

    const SESSION: &str = "crc-poke-test";

    fn pending(kind: PendingTaskKind, label: &str) -> PendingTask {
        PendingTask { id: String::new(), kind, label: label.into() }
    }

    fn tmux(socket: &Path, args: &[impl AsRef<std::ffi::OsStr>]) {
        assert!(Command::new("tmux").arg("-S").arg(socket).args(args).status().unwrap().success());
    }

    #[test]
    fn targets_the_tmux_session_the_env_container_starts_claude_in() {
        let entrypoint = include_str!("../../../docker/entrypoint.sh");
        assert!(entrypoint.contains("AGENT_SESSION=\"${CRC_TMUX_SESSION:?"));
        assert!(entrypoint.contains("start-agent-session.sh \"$AGENT_SESSION\""));
        assert_eq!(AGENT_TMUX_SESSION, "crc");
    }

    #[test]
    fn types_the_message_literally_and_submits_it_as_one_line_in_a_real_tmux_session() {
        let root = tempfile::tempdir().unwrap();
        let socket = root.path().join("tmux.sock");
        let received = root.path().join("received.txt");
        let shell = format!("stty -echo; head -n 1 > '{}'", received.display());
        tmux(&socket, &["new-session", "-d", "-s", SESSION, &shell]);
        let waiting = [pending(PendingTaskKind::Shell, "Wait for \"CI\"; `echo hi` $HOME")];
        let message = format!("{} Enter C-c", build_stall_poke_prompt(Some(&waiting), 30));

        let commands = build_poke_commands(SESSION, &message).unwrap();
        for command in [&commands.type_message, &commands.submit] {
            assert_eq!(command[0], "tmux");
            tmux(&socket, &command[1..]);
        }

        let expected = format!("{message}\n");
        let deadline = Instant::now() + Duration::from_secs(5);
        while std::fs::read_to_string(&received).unwrap_or_default() != expected && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(20));
        }
        assert_eq!(std::fs::read_to_string(&received).unwrap(), expected);
    }

    #[test]
    fn refuses_a_message_that_would_be_split_across_several_submissions() {
        for message in ["first line\nsecond line", "carriage\rreturn", ""] {
            let error = build_poke_commands(SESSION, message).err().unwrap().to_string();
            assert!(error.contains("single non-empty line"), "{error}");
        }
    }

    #[test]
    fn names_each_pending_background_task_and_how_to_deal_with_hung_ones() {
        let prompt = build_stall_poke_prompt(
            Some(&[
                pending(PendingTaskKind::Shell, "Wait for\nCI"),
                pending(PendingTaskKind::Monitor, "Watch the build log"),
                pending(PendingTaskKind::Agent, "Review the diff"),
                pending(PendingTaskKind::Remote, "Remote work"),
            ]),
            30,
        );
        assert!(prompt.contains("over 30 minutes"));
        assert!(prompt.contains(
            "shell \"Wait for CI\", monitor \"Watch the build log\", agent \"Review the diff\", remote \"Remote work\""
        ));
        assert!(prompt.contains("Stop any that are hung"));
        assert!(!prompt.contains("TaskStop"));
        build_poke_commands(SESSION, &prompt).unwrap();
    }

    #[test]
    fn tells_a_silent_agent_to_interrupt_a_hung_command() {
        for pending_tasks in [None, Some(&[][..])] {
            let prompt = build_stall_poke_prompt(pending_tasks, 30);
            assert!(prompt.contains("No activity has been recorded in this session for over 30 minutes"));
            assert!(prompt.contains("interrupt it and retry it in the background"));
            build_poke_commands(SESSION, &prompt).unwrap();
        }
    }
}
