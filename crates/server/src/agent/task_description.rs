use anyhow::{Context, Result};
use serde_json::Value;

use super::harness::{Harness, option};
use super::text::{is_js_whitespace, js_trim, write_file};
use super::{read_stdin, run_dir, write_stdout};

const MAX_UTF16_LENGTH: usize = 500;

pub const TASK_DESCRIPTION_FILE: &str = "crc-current-task-description";

pub fn run_hook(args: &[&str]) -> Result<()> {
    let harness = Harness::from_args(args)?;
    let payload = harness.read_payload(&read_stdin()?).context("the hook payload is malformed")?;
    let resume_prompt = std::env::var("CRC_RESUME_PROMPT").ok();
    if let Some(description) = task_description_for(payload.prompt.as_ref(), resume_prompt.as_deref()) {
        write_file(&run_dir().join(TASK_DESCRIPTION_FILE), &format!("{description}\n"))?;
    }
    write_stdout(&harness.event_reply(option(args, "--event")))
}

fn task_description_for(prompt: Option<&Value>, resume_prompt: Option<&str>) -> Option<String> {
    let trimmed = js_trim(prompt.and_then(Value::as_str).unwrap_or_default());
    if trimmed.is_empty() || resume_prompt == Some(trimmed) {
        return None;
    }
    let words: Vec<&str> = trimmed.split(is_js_whitespace).filter(|word| !word.is_empty()).collect();
    Some(first_utf16_units(&words.join(" ")))
}

fn first_utf16_units(text: &str) -> String {
    let units: Vec<u16> = text.encode_utf16().take(MAX_UTF16_LENGTH).collect();
    String::from_utf16_lossy(&units)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn truncates_to_500_utf16_units_as_node_did() {
        let description = task_description_for(Some(&format!("a{}", "\u{1f600}".repeat(400)).into()), None).unwrap();
        assert_eq!(description, format!("a{}\u{fffd}", "\u{1f600}".repeat(249)));
    }
}
