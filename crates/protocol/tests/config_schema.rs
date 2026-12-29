use crc_protocol::{AgentKind, ConfigFile};
use serde_json::{Value, json};

fn config_file(overrides: Value) -> Value {
    let mut file = json!({
        "git": { "email": "bot@example.com", "username": "bot" },
        "oauth": { "accessToken": "token" },
        "configurations": [{ "name": "default" }],
    });
    for (key, value) in overrides.as_object().unwrap() {
        file[key] = value.clone();
    }
    file
}

fn assert_rejected(file: Value, expected: &str) {
    let error = ConfigFile::parse(file.clone()).unwrap_err();
    assert!(error.contains(expected), "{error:?} does not mention {expected:?} for {file}");
}

#[test]
fn rejected_docker_blocks_are_explained_wherever_they_are_placed() {
    let mount = |mount: Value| json!({ "mounts": [mount] });
    let propagation = json!({ "propagation": "rprivate" });
    let driver = json!({ "driver_config": { "name": "local" } });
    for (block, expected) in [
        (json!({ "auto_remove": true }), "auto_remove must not be enabled"),
        (json!({ "auto_remove": true }), "transcripts needed to resume"),
        (mount(json!({ "type": "bind", "target": "/data" })), "bind mount requires a source"),
        (mount(json!({ "type": "tmpfs", "source": "x", "target": "/scratch" })), "tmpfs mount must not have a source"),
        (
            mount(json!({ "type": "volume", "source": "/x", "target": "/y", "tmpfs_options": { "size_bytes": 1024 } })),
            "tmpfs_options is only allowed on a",
        ),
        (
            mount(json!({ "type": "bind", "source": "/x", "target": "/y", "volume_options": driver })),
            "volume_options is only allowed on a",
        ),
        (
            mount(json!({ "type": "volume", "source": "/x", "target": "/y", "bind_options": propagation })),
            "bind_options is only allowed on a",
        ),
        (json!({ "cdi_devices": ["gpu"] }), "fully qualified"),
        (json!({ "device_requests": [{ "driver": "nvidia" }] }), "device_requests"),
        (json!({ "not_a_docker_field": true }), "not_a_docker_field"),
    ] {
        assert_rejected(config_file(json!({ "docker": block })), expected);
        assert_rejected(config_file(json!({ "configurations": [{ "name": "default", "docker": block }] })), expected);
    }
}

#[test]
fn other_rejected_keys_and_credentials_are_explained() {
    assert_rejected(config_file(json!({ "root_domain": "example.com" })), "root_domain");
    let oauth = json!({ "auth_method": "consumer", "token": { "refresh_token": "1//refresh" } });
    for gemini in [json!({ "api_key": "key", "oauth": oauth }), json!({})] {
        assert_rejected(
            config_file(json!({ "gemini": gemini })),
            "a gemini block must set exactly one of api_key or oauth",
        );
    }
}

#[test]
fn an_explicit_null_means_the_setting_is_not_given() {
    let defaults = json!({ "docker": { "memory": 1024, "runtime": null }, "gitlab_url": null });
    let with_nulls = json!({ "name": "default", "agent": null, "docker": { "memory": null, "mounts": null } });
    let file = config_file(defaults.clone());
    let nulled = config_file(json!({ "docker": defaults["docker"], "configurations": [with_nulls] }));
    let resolve = |file| ConfigFile::parse(file).unwrap().resolve().unwrap();
    assert_eq!(resolve(nulled), resolve(file));
}

#[test]
fn a_configurations_mounts_replace_the_top_level_default_mounts() {
    let mounts = |target: &str| json!({ "mounts": [{ "type": "tmpfs", "target": target }] });
    let file = config_file(json!({
        "docker": mounts("/default"),
        "configurations": [{ "name": "default", "docker": mounts("/override") }],
    }));
    let resolved = ConfigFile::parse(file).unwrap().resolve().unwrap();
    let docker = resolved.configurations[0].docker.as_ref().unwrap();
    let targets: Vec<&str> = docker.mounts.iter().flatten().map(|mount| mount.target.as_str()).collect();
    assert_eq!(targets, ["/override"]);
}

#[test]
fn every_agent_has_a_display_name_for_the_ui() {
    assert_eq!(AgentKind::Claude.display_name(), "Claude Code");
    assert_eq!(AgentKind::Antigravity.display_name(), "Antigravity");
}
