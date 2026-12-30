use std::path::{Path, PathBuf};

use serde_json::Value;

use super::{Finished, Sandbox, agent_hook, run, system_path, write_stub};

const NO_OUTPUT_STUB: &str = "#!/bin/bash\nexit 0\n";

#[derive(Clone, Copy, PartialEq)]
pub enum Repo {
    None,
    Local,
    Pushed,
    PushedAndDirty,
}

pub struct Stop {
    pub stdout: String,
    pub decision: Option<Value>,
    pub status: Value,
}

impl Stop {
    pub fn state(&self) -> &str {
        self.status["state"].as_str().unwrap()
    }

    pub fn pending(&self) -> &Value {
        &self.status["pendingTasks"]
    }

    pub fn verdict(&self) -> &str {
        self.decision.as_ref().expect("the hook allowed the stop")["decision"].as_str().unwrap()
    }

    pub fn reason(&self) -> &str {
        self.decision.as_ref().expect("the hook allowed the stop")["reason"].as_str().unwrap()
    }

    pub fn blocked_over(&self, reason: &str) {
        assert_eq!(self.verdict(), "block");
        self.mentions(reason);
    }

    pub fn mentions(&self, text: &str) {
        assert!(self.reason().contains(text), "{:?} does not mention {text:?}", self.reason());
    }
}

pub struct GitSandbox {
    pub files: Sandbox,
    pub workspace: PathBuf,
}

impl GitSandbox {
    pub fn new(repo: Repo) -> Self {
        let files = Sandbox::new();
        std::fs::create_dir(files.path("bin")).unwrap();
        let workspace = files.path("workspace");
        std::fs::create_dir(&workspace).unwrap();
        let sandbox = Self { files, workspace };
        for name in ["gh", "glab"] {
            sandbox.stub(name, NO_OUTPUT_STUB);
        }
        if repo == Repo::None {
            return sandbox;
        }

        sandbox.git(&["init", "-b", "main"]);
        sandbox.files.write("workspace/README.md", "hello\n");
        sandbox.git(&["add", "."]);
        sandbox.git(&["commit", "-m", "initial"]);
        if repo == Repo::Local {
            return sandbox;
        }

        let remote = sandbox.files.text_path("remote.git");
        sandbox.git(&["init", "--bare", &remote]);
        sandbox.git(&["remote", "add", "origin", &remote]);
        sandbox.git(&["push", "-u", "origin", "main"]);
        if repo == Repo::PushedAndDirty {
            sandbox.files.write("workspace/README.md", "uncommitted\n");
        }
        sandbox
    }

    pub fn git(&self, args: &[&str]) -> String {
        let env = [
            ("HOME", self.files.text_path("")),
            ("GIT_AUTHOR_NAME", "crc test".into()),
            ("GIT_AUTHOR_EMAIL", "crc@example.com".into()),
            ("GIT_COMMITTER_NAME", "crc test".into()),
            ("GIT_COMMITTER_EMAIL", "crc@example.com".into()),
        ];
        let directory = self.workspace.to_str().unwrap();
        run("git", &[&["-C", directory], args].concat(), &env, "").succeeded().stdout.trim().to_string()
    }

    pub fn bin(&self) -> PathBuf {
        self.files.path("bin")
    }

    pub fn stub(&self, name: &str, body: &str) {
        write_stub(&self.bin(), name, body);
    }

    pub fn write_transcript(&self, entries: &[Value]) -> String {
        self.files.write("session.jsonl", super::transcript::transcript(entries));
        self.files.text_path("session.jsonl")
    }

    pub fn try_stop(&self, payload: &Value, args: &[&str], extra_env: &[(&str, &str)]) -> Finished {
        let mut env = vec![
            ("PATH", format!("{}:{}", self.bin().display(), system_path())),
            ("HOME", self.files.text_path("")),
            ("CRC_WORKSPACE_DIR", self.workspace.to_str().unwrap().into()),
            ("CRC_RUN_DIR", self.files.text_path("")),
            self.files.status_env(),
        ];
        env.extend(extra_env.iter().map(|(name, value)| (*name, value.to_string())));
        agent_hook(&[&["git-hygiene"], args].concat(), &env, &payload.to_string())
    }

    pub fn stop_with(&self, payload: &Value, args: &[&str], extra_env: &[(&str, &str)]) -> Stop {
        let stdout = self.try_stop(payload, args, extra_env).succeeded().stdout;
        Stop {
            decision: (!stdout.trim().is_empty()).then(|| serde_json::from_str(&stdout).unwrap()),
            status: self.files.status().unwrap(),
            stdout,
        }
    }

    pub fn stop(&self, payload: &Value) -> Stop {
        self.stop_with(payload, &[], &[])
    }

    pub fn holds(&self, name: &str) -> bool {
        Path::exists(&self.files.path(name))
    }
}
