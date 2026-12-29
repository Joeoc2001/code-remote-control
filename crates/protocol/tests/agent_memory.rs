use crc_protocol::RepoSource;
use crc_protocol::prompts::forge_body_guidance;

const CONTAINER_MEMORY: &str = include_str!("../../../docker/agent-memory.md");

#[test]
fn carries_both_forges_guidance_word_for_word() {
    for source in [RepoSource::Github, RepoSource::Gitlab] {
        assert!(CONTAINER_MEMORY.contains(forge_body_guidance(source)), "docker/agent-memory.md has drifted");
    }
}

#[test]
fn covers_sessions_started_without_a_task_prompt() {
    assert!(CONTAINER_MEMORY.contains("## Posting descriptions and comments to GitHub"));
    assert!(CONTAINER_MEMORY.contains("## Posting descriptions and comments to GitLab"));
}
