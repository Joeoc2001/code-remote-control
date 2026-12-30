use std::io::Read;
use std::process::{Command, Stdio};
use std::time::Duration;

use regex::Regex;
use serde_json::{Value, json};

use crate::support::{repo_file, repo_path, run, system_path};

fn dockerfile() -> String {
    repo_file("docker/Dockerfile.env")
}

fn entrypoint() -> String {
    repo_file("docker/entrypoint.sh")
}

fn workflow() -> String {
    repo_file(".github/workflows/build.yml")
}

fn captures(pattern: &str, text: &str) -> Vec<String> {
    Regex::new(pattern).unwrap().captures_iter(text).map(|captures| captures[1].to_string()).collect()
}

fn capture(pattern: &str, text: &str) -> String {
    captures(pattern, text).into_iter().next().unwrap_or_else(|| panic!("nothing matches {pattern}"))
}

fn assert_matches(pattern: &str, text: &str) {
    assert!(Regex::new(pattern).unwrap().is_match(text), "nothing matches {pattern}");
}

fn assert_no_match(pattern: &str, text: &str) {
    let found = Regex::new(pattern).unwrap().find(text).map(|found| found.as_str());
    assert_eq!(found, None, "{pattern}");
}

fn image_inputs() -> Vec<String> {
    let mut inputs = captures("(?m)^ARG ([A-Z0-9_]+)", &dockerfile());
    inputs.sort();
    inputs.dedup();
    assert!(!inputs.is_empty());
    inputs
}

fn recorded_inputs() -> Vec<String> {
    image_inputs().into_iter().filter(|input| input != "ANTIGRAVITY_CLI_SHA512").collect()
}

fn copy_destination(source: &str) -> String {
    let dockerfile = dockerfile();
    let line = dockerfile
        .lines()
        .find(|line| line.starts_with("COPY ") && line.contains(source))
        .unwrap_or_else(|| panic!("Dockerfile.env does not COPY {source}"));
    line.split_whitespace().last().unwrap().to_string()
}

fn base_images(source: &str) -> Vec<String> {
    captures(r"(?m)^FROM (\S+)", source)
}

fn assert_made_executable(installed_path: &str) {
    assert_matches(&format!(r"RUN chmod \+x [^\n]*{}", regex::escape(installed_path)), &dockerfile());
}

#[test]
fn the_base_image_follows_the_latest_build_box() {
    assert!(dockerfile().starts_with("ARG BUILD_BOX_DIGEST\n"));
    assert_eq!(base_images(&dockerfile()).last().unwrap(), "ghcr.io/joeoc2001/build-box@${BUILD_BOX_DIGEST:?}");
    assert!(
        workflow().contains("BUILD_BOX_DIGEST=$(docker buildx imagetools inspect ghcr.io/joeoc2001/build-box:latest ")
    );
}

#[test]
fn the_dockerfile_pins_no_input_and_refuses_to_build_without_one() {
    assert_no_match("(?m)^ARG [A-Z0-9_]+=.*$", &dockerfile());
    for input in image_inputs() {
        assert!(dockerfile().contains(&format!("${{{input}:?}}")), "Dockerfile.env builds without {input}");
    }
}

#[test]
fn the_build_workflow_resolves_every_input_and_passes_it_to_the_env_image_build() {
    for input in image_inputs() {
        assert!(workflow().contains(&format!("echo \"{input}=")), "build.yml does not resolve {input}");
        let argument = format!("{input}=${{{{ env.{input} }}}}");
        assert!(workflow().contains(&argument), "build.yml does not pass {input} as a build arg");
    }
}

#[test]
fn entrypoint_sh_is_valid_bash() {
    run("bash", &["-n", repo_path("docker/entrypoint.sh").to_str().unwrap()], &[], "").succeeded();
}

#[test]
fn the_session_script_is_installed_at_the_path_the_entrypoint_invokes() {
    let installed_path = copy_destination("docker/start-agent-session.sh");

    assert!(entrypoint().contains(&format!("{installed_path} \"$AGENT_SESSION\"")));
}

#[test]
fn the_installed_session_script_is_made_executable() {
    assert_made_executable(&copy_destination("docker/start-agent-session.sh"));
}

#[test]
fn the_gpu_check_is_installed_executable_at_the_path_the_servers_healthcheck_runs() {
    let installed_path = copy_destination("docker/check-gpu.sh");
    let recorded = repo_file("fixtures/parity/docker.jsonl");
    let healthchecks: Vec<Value> = recorded
        .lines()
        .map(|line| serde_json::from_str::<Value>(line).unwrap())
        .filter(|case| case["name"] == "buildGpuHealthcheck" && !case["output"].is_null())
        .collect();

    assert!(!healthchecks.is_empty());
    for healthcheck in healthchecks {
        assert_eq!(healthcheck["output"]["Test"], json!(["CMD", installed_path]));
    }
    assert_made_executable(&installed_path);
}

#[test]
fn the_image_provides_vulkaninfo_for_the_gpu_check() {
    assert_matches(r"apt-get install -y --no-install-recommends [^\n]*\bvulkan-tools\b", &dockerfile());
}

#[test]
fn the_agent_memory_is_installed_as_both_claude_codes_and_antigravitys_user_memory() {
    assert_eq!(
        captures(r"(?m)^COPY docker/agent-memory\.md (\S+)$", &dockerfile()),
        ["/root/.claude/CLAUDE.md", "/root/.gemini/GEMINI.md"]
    );
}

#[test]
fn the_agent_memory_names_no_single_agent() {
    let memory = repo_file("docker/agent-memory.md");

    assert!(memory.starts_with("# Agent memory\n"));
    assert_no_match("Claude|Antigravity|Gemini", &memory);
}

#[test]
fn claude_code_is_told_to_send_no_agent_progress_summary_requests() {
    assert_matches("(?m)^ENV CLAUDE_CODE_DISABLE_AGENT_PROGRESS_SUMMARIES=1$", &dockerfile());
    assert_no_match("BUN_OPTIONS", &dockerfile());
}

#[test]
fn the_antigravity_cli_is_installed_as_agy_from_a_pinned_checksum_verified_release() {
    let dockerfile = dockerfile();
    for step in [
        "ARG ANTIGRAVITY_CLI_URL\nARG ANTIGRAVITY_CLI_SHA512\n",
        r#"curl -fsSL -o /tmp/antigravity-cli.tar.gz "${ANTIGRAVITY_CLI_URL:?}""#,
        r#"echo "${ANTIGRAVITY_CLI_SHA512:?}  /tmp/antigravity-cli.tar.gz" | sha512sum -c -"#,
        "install -m 0755 /tmp/antigravity /usr/local/bin/agy",
    ] {
        assert!(dockerfile.contains(step), "Dockerfile.env lacks {step}");
    }
}

#[test]
fn the_image_is_the_only_source_of_the_antigravity_cli_version() {
    assert_matches("(?m)^ENV AGY_CLI_DISABLE_AUTO_UPDATE=1$", &dockerfile());
}

#[test]
fn the_build_workflow_takes_the_antigravity_release_from_its_manifest() {
    for input in ["ANTIGRAVITY_CLI_URL", "ANTIGRAVITY_CLI_SHA512"] {
        assert!(workflow().contains(&format!("echo \"{input}=$(jq -er ")), "build.yml does not resolve {input}");
    }
}

#[test]
fn every_version_input_except_the_checksum_is_recorded_as_an_image_label() {
    let labels = captures(r"(?m)^(LABEL (?:.*\\\n)*.*)$", &dockerfile()).join("\n");
    let mut labelled = captures(r#"="\$\{([A-Z0-9_]+)\}""#, &labels);
    labelled.sort();

    assert_eq!(labelled, recorded_inputs());
}

#[test]
fn the_build_workflow_writes_every_resolved_env_tool_version_to_the_job_summary() {
    let workflow = workflow();
    let pattern = r"- name: Record resolved env tool versions\n[\s\S]*?GITHUB_STEP_SUMMARY";
    let summary = Regex::new(pattern).unwrap().find(&workflow).unwrap();

    for input in recorded_inputs() {
        assert!(summary.as_str().contains(&format!("${{{input}}}")), "the job summary omits {input}");
        let resolved = workflow.find(&format!("echo \"{input}=")).unwrap();
        assert!(resolved < summary.start(), "{input} is resolved after the summary is written");
    }
}

#[test]
fn crc_agent_is_installed_where_both_harnesses_hook_commands_look_for_it() {
    let mut commands = captures(r#""command": "(\S+) hook "#, &repo_file("fixtures/claude-settings.template.json"));
    commands.dedup();

    assert_eq!(commands, [copy_destination("release/crc-agent")]);
}

#[test]
fn the_image_is_labelled_with_the_contract_its_tag_names_and_never_moves_the_tag_old_servers_pull() {
    let contract = capture(r#"(?m)^LABEL crc\.env\.contract="(\d+)"$"#, &dockerfile());

    assert!(workflow().contains(&format!("${{{{ env.ENV_IMAGE }}}}:contract-{contract}\n")));
    assert!(!workflow().contains("${{ env.ENV_IMAGE }}:latest"));
}

#[cfg(feature = "server")]
#[test]
fn the_image_is_labelled_with_the_contract_the_server_requires() {
    let contract = capture(r#"(?m)^LABEL crc\.env\.contract="(\d+)"$"#, &dockerfile());

    assert_eq!(contract, crc_server::docker::ENV_CONTRACT.to_string());
}

#[test]
fn the_rust_stages_build_with_the_toolchain_the_workspace_pins_and_the_images_need_no_javascript_of_ours() {
    let channel = capture(r#"(?m)^channel = "(.+)"$"#, &repo_file("rust-toolchain.toml"));

    for source in [dockerfile(), repo_file("docker/Dockerfile.app")] {
        let toolchains: Vec<_> = base_images(&source).into_iter().filter(|image| image.starts_with("rust:")).collect();
        assert!(!toolchains.is_empty());
        for image in toolchains {
            assert!(image.starts_with(&format!("rust:{channel}-")), "{image} is not Rust {channel}");
        }
        assert_no_match(r"tsx|agent-hooks|packages/|(?m)^COPY .*\.[cm]?[jt]s\b", &source);
    }
    assert_no_match(r"tsx|\bnode\b", &entrypoint());
}

#[test]
fn the_directories_the_server_injects_antigravity_files_into_exist_in_the_image() {
    assert_matches(
        r"RUN mkdir -p [^\n]*/root/\.gemini/config[^\n]*/root/\.gemini/antigravity-cli/cache",
        &dockerfile(),
    );
}

#[test]
fn the_entrypoint_takes_the_tmux_session_name_from_the_server_instead_of_hardcoding_it() {
    assert_matches(r#"AGENT_SESSION="\$\{CRC_TMUX_SESSION:\?[^}]*\}""#, &entrypoint());
    assert!(!entrypoint().contains("AGENT_SESSION=\"crc\""));
}

#[test]
fn the_entrypoint_refuses_to_start_without_a_tmux_session_name() {
    let line = capture("(?m)^(AGENT_SESSION=.*)$", &entrypoint());
    let script = format!("set -e; {line}; echo \"$AGENT_SESSION\"");

    run("bash", &["-c", &script], &[], "").failed_with("CRC_TMUX_SESSION must name");
    let named = run("bash", &["-c", &script], &[("CRC_TMUX_SESSION", "crc".into())], "").succeeded();
    assert_eq!(named.stdout, "crc\n");
}

#[test]
fn the_image_serves_no_web_terminal_of_its_own() {
    assert_no_match("ttyd", &entrypoint());
    assert_no_match("(?i)ttyd", &dockerfile());
}

#[test]
fn the_metadata_server_starts_only_after_the_agent_session() {
    let entrypoint = entrypoint();
    let session = entrypoint.find("/opt/crc/start-agent-session.sh \"$AGENT_SESSION\"").unwrap();

    assert!(session < entrypoint.find("crc-agent serve").unwrap());
}

fn supervision(metadata_server: &str) -> String {
    let entrypoint = entrypoint();
    let start = entrypoint.find("echo \"Starting container metadata server...\"").unwrap();
    format!("set -e\ncrc-agent() {{ {metadata_server}; }}\n{}", &entrypoint[start..])
}

#[test]
fn the_container_blocks_for_as_long_as_the_metadata_server_runs_and_stops_on_sigterm() {
    let mut container = Command::new("bash")
        .args(["-c", &supervision("exec sleep 30")])
        .env_clear()
        .env("PATH", system_path())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    std::thread::sleep(Duration::from_millis(500));
    assert_eq!(container.try_wait().unwrap(), None);

    run("bash", &["-c", &format!("kill -TERM {}", container.id())], &[], "").succeeded();
    let mut stderr = String::new();
    container.stderr.take().unwrap().read_to_string(&mut stderr).unwrap();
    assert_eq!(container.wait().unwrap().code(), Some(143), "{stderr}");
}

#[test]
fn the_container_fails_loudly_when_the_metadata_server_exits_whatever_its_status() {
    for status in [0, 7] {
        let exited = run("bash", &["-c", &supervision(&format!("exit {status}"))], &[], "");

        assert_eq!(exited.status, 1);
        exited.failed_with(&format!("metadata server exited with status {status}"));
    }
}

#[test]
fn the_app_image_ships_the_terminal_font_at_the_url_the_client_loads() {
    let dockerfile = repo_file("docker/Dockerfile.app");
    let font = capture(r#"url\("/fonts/([^"]+)\.woff2"\)"#, &repo_file("crates/client/index.css"));

    assert!(dockerfile.contains(&format!("woff2_compress /fonts/{font}.ttf")));
    assert!(dockerfile.contains("COPY --from=font /fonts/ ./client/fonts/"));
    assert!(dockerfile.contains("${NERD_FONT_VERSION:?}"));
    assert_eq!(workflow().matches("NERD_FONT_VERSION=${{ env.NERD_FONT_VERSION }}").count(), 2);
}

#[test]
fn the_entrypoint_no_longer_launches_claude_itself() {
    assert!(!entrypoint().contains("CRC_INITIAL_PROMPT"));
    assert!(!entrypoint().contains("tmux new-session"));
}
