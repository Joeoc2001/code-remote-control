use std::os::unix::fs::symlink;

use serde_json::Value;

use super::{CRC_AGENT, Finished, Sandbox, repo_path, run, system_path, wait_until, write_stub};

pub const AWKWARD_PROMPT: &str = r#"Fix the "quoting" bug in $HOME; `echo hi` && rm -rf / -- now"#;

const RECORD_ARGV: &str = r#"#!/bin/bash
record_argv() {
  local file="$1"
  shift
  : > "$file"
  for arg in "$@"; do printf '%s\0' "$arg" >> "$file"; done
}
"#;

const TMUX_STUB: &str = r#"
record_argv "$CRC_TEST_DIR/tmux-argv" "$@"
[ "$1" = "new-session" ] || exit 90
[ "$2" = "-d" ] || exit 91
[ "$3" = "-s" ] || exit 92
shift 4
exec "$@"
"#;

const AGY_USAGE_STUB: &str = r#"
if [ "$1" = "usage" ]; then
  record_argv "$CRC_TEST_DIR/agy-usage-argv" "$@"
  printf '%s\n' "${CRC_TEST_AGY_USAGE_OUTPUT:-Signed in}"
  exit "${CRC_TEST_AGY_USAGE_EXIT_STATUS:-0}"
fi
"#;

const AGENT_STUB: &str = r#"
record_argv "$CRC_TEST_DIR/agent-argv" "$@"
printf '%s' "${CRC_RESUME_PROMPT-}" > "$CRC_TEST_DIR/resume-prompt-env"
: > "$CRC_TEST_DIR/agent-done"
exit "${CRC_TEST_AGENT_EXIT_STATUS:-0}"
"#;

pub fn start_session_script() -> String {
    repo_path("docker/start-agent-session.sh").to_str().unwrap().to_string()
}

pub struct Session {
    pub agent: Option<&'static str>,
    pub args: Vec<&'static str>,
    pub transcripts: Option<Vec<&'static str>>,
    pub transcript_directories: Vec<&'static str>,
    pub instance_status: Option<Value>,
    pub last_conversations: Option<Value>,
    pub env: Vec<(&'static str, String)>,
}

pub struct Started {
    pub output: Finished,
    pub tmux_argv: Option<Vec<String>>,
    pub agent_argv: Option<Vec<String>>,
    pub usage_argv: Option<Vec<String>>,
    pub resume_prompt_env: Option<String>,
    pub started_at: Option<String>,
    pub instance_status: Option<Value>,
}

impl Started {
    pub fn succeeded(self) -> Self {
        assert_eq!(self.output.status, 0, "{:?}", self.output);
        self
    }

    pub fn argv(&self) -> Vec<&str> {
        self.agent_argv.as_ref().expect("the agent never ran").iter().map(String::as_str).collect()
    }

    pub fn tmux(&self) -> Vec<&str> {
        self.tmux_argv.as_ref().expect("tmux never ran").iter().map(String::as_str).collect()
    }

    pub fn says(&self, text: &str) {
        assert!(self.output.stdout.contains(text), "{:?} does not mention {text:?}", self.output);
    }

    pub fn refused_with(&self, message: &str) {
        self.output.failed_with(message);
        assert_eq!(self.tmux_argv, None);
        assert_eq!(self.agent_argv, None);
    }
}

impl Session {
    pub fn claude() -> Self {
        Self {
            agent: Some("claude"),
            args: vec!["crc"],
            transcripts: Some(Vec::new()),
            transcript_directories: Vec::new(),
            instance_status: None,
            last_conversations: None,
            env: Vec::new(),
        }
    }

    pub fn antigravity() -> Self {
        Self { agent: Some("antigravity"), ..Self::claude() }.env("CRC_ANTIGRAVITY_AUTH", "oauth")
    }

    pub fn antigravity_without_auth() -> Self {
        Self { agent: Some("antigravity"), ..Self::claude() }
    }

    pub fn transcripts(self, names: &[&'static str]) -> Self {
        Self { transcripts: Some(names.to_vec()), ..self }
    }

    pub fn status(self, status: Value) -> Self {
        Self { instance_status: Some(status), ..self }
    }

    pub fn last_conversations(self, conversations: Value) -> Self {
        Self { last_conversations: Some(conversations), ..self }
    }

    pub fn env(mut self, name: &'static str, value: &str) -> Self {
        self.env.push((name, value.to_string()));
        self
    }

    pub fn prompt(self, prompt: &str) -> Self {
        self.env("CRC_INITIAL_PROMPT", prompt)
    }

    fn prepare(&self) -> (Sandbox, Vec<(&'static str, String)>) {
        let sandbox = Sandbox::new();
        let bin = sandbox.path("bin");
        std::fs::create_dir(&bin).unwrap();
        symlink(CRC_AGENT, bin.join("crc-agent")).unwrap();
        if self.agent == Some("antigravity") {
            write_stub(&bin, "agy", &[RECORD_ARGV, AGY_USAGE_STUB, AGENT_STUB].concat());
        } else {
            write_stub(&bin, "claude", &[RECORD_ARGV, AGENT_STUB].concat());
        }

        if let Some(names) = &self.transcripts {
            std::fs::create_dir(sandbox.path("transcripts")).unwrap();
            for name in names {
                sandbox.write(&format!("transcripts/{name}"), "{\"type\":\"user\"}\n");
            }
            for name in &self.transcript_directories {
                std::fs::create_dir(sandbox.path(&format!("transcripts/{name}"))).unwrap();
            }
        }
        if let Some(status) = &self.instance_status {
            sandbox.write_status(status);
        }
        if let Some(conversations) = &self.last_conversations {
            sandbox.write("last_conversations.json", serde_json::to_string_pretty(conversations).unwrap());
        }

        let mut env = vec![
            ("PATH", format!("{}:{}", bin.display(), system_path())),
            ("HOME", sandbox.text_path("")),
            ("CRC_TEST_DIR", sandbox.text_path("")),
            ("CRC_TRANSCRIPT_DIR", sandbox.text_path("transcripts")),
            ("CRC_ANTIGRAVITY_LAST_CONVERSATIONS_PATH", sandbox.text_path("last_conversations.json")),
            ("CRC_RUN_DIR", sandbox.text_path("")),
            sandbox.status_env(),
        ];
        env.extend(self.agent.map(|agent| ("CRC_AGENT", agent.to_string())));
        env.extend(self.env.iter().cloned());
        (sandbox, env)
    }

    fn launch(&self, env: &[(&str, String)]) -> Finished {
        let script = start_session_script();
        run("bash", &[&[script.as_str()], self.args.as_slice()].concat(), env, "")
    }

    pub fn start(&self) -> Started {
        let (sandbox, env) = self.prepare();
        write_stub(&sandbox.path("bin"), "tmux", &[RECORD_ARGV, TMUX_STUB].concat());
        let output = self.launch(&env);
        collect(&sandbox, output)
    }

    pub fn start_under_real_tmux(&self) -> Started {
        let (sandbox, mut env) = self.prepare();
        env.extend([("TMUX_TMPDIR", sandbox.text_path("")), ("TERM", "xterm-256color".into())]);
        let tmux = TmuxServer { env: &env };
        let output = self.launch(tmux.env).succeeded();
        wait_until("tmux to run the agent to completion", || sandbox.path("agent-done").exists());
        collect(&sandbox, output)
    }
}

struct TmuxServer<'a> {
    env: &'a [(&'a str, String)],
}

impl Drop for TmuxServer<'_> {
    fn drop(&mut self) {
        run("tmux", &["kill-server"], self.env, "");
    }
}

fn collect(sandbox: &Sandbox, output: Finished) -> Started {
    let argv = |name: &str| {
        let recorded = sandbox.read(name)?;
        Some(recorded.split_terminator('\0').map(String::from).collect())
    };
    Started {
        tmux_argv: argv("tmux-argv"),
        agent_argv: argv("agent-argv"),
        usage_argv: argv("agy-usage-argv"),
        resume_prompt_env: sandbox.read("resume-prompt-env"),
        started_at: sandbox.read("crc-session-started-at"),
        instance_status: sandbox.status(),
        output,
    }
}

pub fn resume_prompt() -> String {
    Session::claude().transcripts(&["session.jsonl"]).start().succeeded().argv()[1].to_string()
}
