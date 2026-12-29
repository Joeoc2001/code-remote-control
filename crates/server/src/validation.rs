use crc_protocol::{RepoRef, RepoSource};
use serde_json::Value;

pub fn is_valid_container_id(id: &str) -> bool {
    (12..=64).contains(&id.len()) && id.bytes().all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'))
}

fn is_path_segment(segment: &str) -> bool {
    !segment.is_empty() && segment.bytes().all(|byte| byte.is_ascii_alphanumeric() || b"._-".contains(&byte))
}

pub fn repo_name_error(repo_full_name: &str, repo_source: RepoSource) -> Option<&'static str> {
    let segments: Vec<&str> = repo_full_name.split('/').collect();
    let well_formed = segments.iter().all(|segment| is_path_segment(segment));
    match repo_source {
        RepoSource::Github if well_formed && segments.len() == 2 => None,
        RepoSource::Github => Some("GitHub repoFullName must be in owner/repo format"),
        RepoSource::Gitlab if well_formed && segments.len() >= 2 => None,
        RepoSource::Gitlab => Some("GitLab repoFullName must be in namespace/repo format"),
    }
}

pub fn parse_repo_source(value: &str) -> Option<RepoSource> {
    match value {
        "github" => Some(RepoSource::Github),
        "gitlab" => Some(RepoSource::Gitlab),
        _ => None,
    }
}

pub fn parse_repo(repo_source: Option<&str>, repo_full_name: Option<&str>) -> Result<RepoRef, String> {
    let repo_full_name = repo_full_name.filter(|name| !name.is_empty()).ok_or("repoFullName is required")?;
    let repo_source = repo_source.and_then(parse_repo_source).ok_or("repoSource must be 'github' or 'gitlab'")?;
    match repo_name_error(repo_full_name, repo_source) {
        Some(error) => Err(error.to_string()),
        None => Ok(RepoRef { repo_source, repo_full_name: repo_full_name.to_string() }),
    }
}

pub fn parse_repo_fields(body: &Value) -> Result<RepoRef, String> {
    parse_repo(body.get("repoSource").and_then(Value::as_str), body.get("repoFullName").and_then(Value::as_str))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::parity;

    #[test]
    fn matches_the_recorded_typescript_validation() {
        for case in parity("validation") {
            let args = &case["args"];
            match case["name"].as_str().unwrap() {
                "isValidContainerId" => {
                    assert_eq!(is_valid_container_id(args[0].as_str().unwrap()), case["output"], "{case}")
                }
                "parseRepo" => match parse_repo(args[0].as_str(), args[1].as_str()) {
                    Ok(repo) => assert_eq!(serde_json::to_value(repo).unwrap(), case["output"], "{case}"),
                    Err(error) => assert_eq!(serde_json::json!({ "error": error }), case["output"], "{case}"),
                },
                other => panic!("no parity check for {other}"),
            }
        }
    }
}
