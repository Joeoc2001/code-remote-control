use anyhow::{Result, bail};
use serde::Deserialize;
use serde_json::{Value, json};

use super::text::parse_json;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Harness {
    Claude,
    Antigravity,
}

#[derive(Debug, PartialEq)]
pub struct HookPayload {
    pub session_id: Option<String>,
    pub transcript_path: Option<String>,
    pub prompt: Option<Value>,
    pub continued_by_stop_hook: bool,
    pub background_busy: bool,
    pub cancelled_by_user: bool,
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct ClaudePayload {
    session_id: Option<String>,
    transcript_path: Option<String>,
    prompt: Option<Value>,
    stop_hook_active: Option<bool>,
}

#[derive(Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
struct AntigravityPayload {
    conversation_id: Option<String>,
    transcript_path: Option<String>,
    last_user_input: Option<Value>,
    execution_num: Option<i64>,
    continuation_active: Option<bool>,
    fully_idle: Option<bool>,
    termination_reason: Option<String>,
}

pub fn option<'a>(args: &[&'a str], name: &str) -> Option<&'a str> {
    let index = args.iter().position(|arg| *arg == name)?;
    Some(args.get(index + 1).copied().unwrap_or_default())
}

impl Harness {
    pub fn from_args(args: &[&str]) -> Result<Self> {
        match option(args, "--harness") {
            None | Some("claude") => Ok(Harness::Claude),
            Some("antigravity") => Ok(Harness::Antigravity),
            Some(other) => bail!("--harness expects one of claude, antigravity, got '{other}'"),
        }
    }

    pub fn read_payload(self, text: &str) -> serde_json::Result<HookPayload> {
        match self {
            Harness::Claude => parse_json::<ClaudePayload>(text).map(HookPayload::from),
            Harness::Antigravity => parse_json::<AntigravityPayload>(text).map(HookPayload::from),
        }
    }

    pub fn empty_payload(self) -> HookPayload {
        match self {
            Harness::Claude => ClaudePayload::default().into(),
            Harness::Antigravity => AntigravityPayload::default().into(),
        }
    }

    pub fn event_reply(self, event: Option<&str>) -> String {
        match self {
            Harness::Claude => String::new(),
            Harness::Antigravity if event == Some("PreToolUse") => json!({ "decision": "allow" }).to_string(),
            Harness::Antigravity => "{}".to_owned(),
        }
    }

    pub fn stop_allowed_reply(self) -> &'static str {
        match self {
            Harness::Claude => "",
            Harness::Antigravity => "{}",
        }
    }

    pub fn stop_blocked_reply(self, reason: &str) -> String {
        let decision = match self {
            Harness::Claude => "block",
            Harness::Antigravity => "continue",
        };
        json!({ "decision": decision, "reason": reason }).to_string()
    }
}

impl From<ClaudePayload> for HookPayload {
    fn from(payload: ClaudePayload) -> Self {
        HookPayload {
            session_id: payload.session_id,
            transcript_path: payload.transcript_path,
            prompt: payload.prompt,
            continued_by_stop_hook: payload.stop_hook_active == Some(true),
            background_busy: false,
            cancelled_by_user: false,
        }
    }
}

impl From<AntigravityPayload> for HookPayload {
    fn from(payload: AntigravityPayload) -> Self {
        HookPayload {
            session_id: payload.conversation_id,
            transcript_path: payload.transcript_path,
            prompt: payload.last_user_input,
            continued_by_stop_hook: payload.execution_num.is_some_and(|count| count > 0)
                || payload.continuation_active == Some(true),
            background_busy: payload.fully_idle == Some(false),
            cancelled_by_user: payload.termination_reason.as_deref() == Some("USER_CANCELED"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const CONVERSATION_ID: &str = "79ae2b51-61f8-4f51-b847-989d572b72b5";

    fn stop_payload(overrides: Value) -> HookPayload {
        let mut payload = json!({
            "artifactDirectoryPath": "/root/.gemini/antigravity-cli/brain",
            "continuationActive": false,
            "conversationId": CONVERSATION_ID,
            "cwd": "/workspace",
            "executionNum": 0,
            "fullyIdle": true,
            "hookEventName": "Stop",
            "lastUserInput": "do the thing",
            "modelName": "gemini-3.1-pro-low",
            "terminationReason": "NO_TOOL_CALL",
            "transcriptPath": "/transcript_full.jsonl",
            "workspacePaths": ["/workspace"],
        });
        for (key, value) in overrides.as_object().unwrap() {
            payload[key] = value.clone();
        }
        Harness::Antigravity.read_payload(&payload.to_string()).unwrap()
    }

    fn parsed(text: &str) -> Value {
        serde_json::from_str(text).unwrap()
    }

    #[test]
    fn defaults_to_claude_so_the_claude_code_hook_commands_need_no_flag() {
        assert_eq!(Harness::from_args(&[]).unwrap(), Harness::Claude);
        assert_eq!(Harness::from_args(&["working"]).unwrap(), Harness::Claude);
    }

    #[test]
    fn reads_the_harness_from_the_flag_wherever_it_appears() {
        let args = ["working", "--harness", "antigravity", "--event", "PostToolUse"];
        assert_eq!(Harness::from_args(&args).unwrap(), Harness::Antigravity);
        assert_eq!(option(&args, "--event"), Some("PostToolUse"));
    }

    #[test]
    fn fails_loudly_on_a_harness_it_does_not_know() {
        let error = Harness::from_args(&["--harness", "codex"]).unwrap_err().to_string();
        assert_eq!(error, "--harness expects one of claude, antigravity, got 'codex'");
        assert!(Harness::from_args(&["--harness"]).is_err());
    }

    #[test]
    fn normalises_a_claude_code_payload() {
        let payload = Harness::Claude
            .read_payload(r#"{"session_id":"s1","transcript_path":"/t.jsonl","prompt":"hi","stop_hook_active":true}"#)
            .unwrap();
        let expected = HookPayload {
            session_id: Some("s1".into()),
            transcript_path: Some("/t.jsonl".into()),
            prompt: Some("hi".into()),
            continued_by_stop_hook: true,
            background_busy: false,
            cancelled_by_user: false,
        };
        assert_eq!(payload, expected);
        assert!(!Harness::Claude.read_payload(r#"{"session_id":"s1"}"#).unwrap().continued_by_stop_hook);
    }

    #[test]
    fn normalises_an_antigravity_payload() {
        let expected = HookPayload {
            session_id: Some(CONVERSATION_ID.into()),
            transcript_path: Some("/transcript_full.jsonl".into()),
            prompt: Some("do the thing".into()),
            continued_by_stop_hook: false,
            background_busy: false,
            cancelled_by_user: false,
        };
        assert_eq!(stop_payload(json!({})), expected);
    }

    #[test]
    fn treats_a_stop_that_follows_a_forced_continue_as_continued_as_antigravity_counts_executions_per_turn() {
        for overrides in
            [json!({ "executionNum": 1 }), json!({ "executionNum": 10 }), json!({ "continuationActive": true })]
        {
            assert!(stop_payload(overrides).continued_by_stop_hook);
        }
    }

    #[test]
    fn reads_background_work_and_user_cancellation_from_an_antigravity_stop() {
        assert!(stop_payload(json!({ "fullyIdle": false })).background_busy);
        assert!(stop_payload(json!({ "terminationReason": "USER_CANCELED" })).cancelled_by_user);
        assert!(!stop_payload(json!({ "terminationReason": "ERROR" })).cancelled_by_user);
    }

    #[test]
    fn an_antigravity_pre_invocation_payload_without_stop_fields_is_neither_continued_nor_busy() {
        let payload = Harness::Antigravity
            .read_payload(r#"{"conversationId":"c1","lastUserInput":"hi","invocationNum":3}"#)
            .unwrap();
        assert!(!payload.continued_by_stop_hook);
        assert!(!payload.background_busy);
        assert_eq!(payload.prompt, Some("hi".into()));
    }

    #[test]
    fn claude_code_hooks_stay_silent_except_to_block_a_stop() {
        assert_eq!(Harness::Claude.event_reply(Some("PreToolUse")), "");
        assert_eq!(Harness::Claude.event_reply(None), "");
        assert_eq!(Harness::Claude.stop_allowed_reply(), "");
        assert_eq!(Harness::Claude.stop_blocked_reply("why"), r#"{"decision":"block","reason":"why"}"#);
    }

    #[test]
    fn antigravity_hooks_always_answer_in_json_allowing_tools_and_continuing_instead_of_blocking() {
        let harness = Harness::Antigravity;
        assert_eq!(parsed(&harness.event_reply(Some("PreToolUse"))), json!({ "decision": "allow" }));
        assert_eq!(parsed(&harness.event_reply(Some("PostToolUse"))), json!({}));
        assert_eq!(parsed(&harness.event_reply(Some("PreInvocation"))), json!({}));
        assert_eq!(parsed(harness.stop_allowed_reply()), json!({}));
        assert_eq!(parsed(&harness.stop_blocked_reply("why")), json!({ "decision": "continue", "reason": "why" }));
    }
}
