use serde_json::{Value, json};

use crate::support::session::resume_prompt;
use crate::support::{Sandbox, agent_hook};

fn description_for(payload: Value, resume_prompt: Option<&str>) -> Option<String> {
    let sandbox = Sandbox::new();
    let mut env = vec![("CRC_RUN_DIR", sandbox.text_path(""))];
    env.extend(resume_prompt.map(|prompt| ("CRC_RESUME_PROMPT", prompt.to_string())));
    agent_hook(&["task-description"], &env, &payload.to_string()).succeeded();
    sandbox.description().map(|description| description.strip_suffix('\n').unwrap().to_string())
}

fn recorded(prompt: &str) -> Option<String> {
    description_for(json!({ "prompt": prompt }), None)
}

#[test]
fn normalises_whitespace() {
    assert_eq!(recorded("  Fix   the\n\tbug  ").unwrap(), "Fix the bug");
}

#[test]
fn truncates_to_500_characters() {
    assert_eq!(recorded(&"a".repeat(600)).unwrap(), "a".repeat(500));
}

#[test]
fn ignores_empty_and_non_string_prompts() {
    assert_eq!(recorded(""), None);
    assert_eq!(recorded("   \n "), None);
    assert_eq!(description_for(json!({}), None), None);
    assert_eq!(description_for(json!({ "prompt": 42 }), None), None);
}

#[test]
fn ignores_the_resume_prompt_the_entrypoint_sends_after_a_restart() {
    let prompt = resume_prompt();

    assert_eq!(description_for(json!({ "prompt": prompt }), Some(&prompt)), None);
}

#[test]
fn still_records_real_prompts_while_a_resume_prompt_is_configured() {
    let description = description_for(json!({ "prompt": "Address issue #84" }), Some(&resume_prompt()));

    assert_eq!(description.unwrap(), "Address issue #84");
}

#[test]
fn records_the_resume_prompt_text_when_it_is_not_the_configured_resume_prompt() {
    let prompt = resume_prompt();

    assert_eq!(description_for(json!({ "prompt": prompt }), Some("something else")).unwrap(), prompt);
}
