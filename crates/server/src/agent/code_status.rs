use std::path::Path;
use std::process::{Command, Stdio};

use anyhow::{Context, Result, anyhow, bail};
use crc_protocol::metadata::{ContainerCodeStatus, ForgeProvider, PipelineStatus, ReviewRequestStatus};
use crc_protocol::prompts::IS_MATERIAL_PATH;
use crc_protocol::time::iso;
use serde::Deserialize;
use serde::de::DeserializeOwned;
use serde_json::Value;

use super::is_material::read_is_material_change;
use super::task_description::TASK_DESCRIPTION_FILE;
use super::text::{js_trim, parse_json, read_optional};
use super::{DEFAULT_RUN_DIR, env_non_empty};

const WORKSPACE_DIR: &str = "/workspace";
const CREATED_ISSUE_URL_PATH: &str = "/run/crc-created-issue-url";
const FAILURE_STATES: [&str; 5] = ["FAILURE", "ERROR", "CANCELLED", "TIMED_OUT", "ACTION_REQUIRED"];
const RUNNING_STATES: [&str; 5] = ["PENDING", "IN_PROGRESS", "QUEUED", "WAITING", "EXPECTED"];

#[derive(Default)]
struct ForgeStatus {
    review_request: Option<ReviewRequestStatus>,
    pipeline: Option<PipelineStatus>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct GithubPr {
    number: u64,
    title: String,
    url: String,
    state: String,
    is_draft: bool,
    head_ref_name: String,
    base_ref_name: String,
    status_check_rollup: Option<Vec<GithubCheck>>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct GithubCheck {
    state: Option<String>,
    details_url: Option<String>,
}

#[derive(Deserialize)]
struct GitlabMr {
    iid: u64,
    title: String,
    web_url: String,
    state: String,
    draft: bool,
    source_branch: String,
    target_branch: String,
    head_pipeline: Option<GitlabPipeline>,
    pipeline: Option<GitlabPipeline>,
}

#[derive(Deserialize)]
struct GitlabPipeline {
    status: Option<String>,
    web_url: Option<String>,
    url: Option<String>,
}

pub fn build_code_status() -> Result<ContainerCodeStatus> {
    let run_dir = Path::new(DEFAULT_RUN_DIR);
    let mut warnings = Vec::new();
    let branch = run_command("git", &["rev-parse", "--abbrev-ref", "HEAD"])?;
    let commit_sha = run_command("git", &["rev-parse", "--short", "HEAD"])?;
    let head_sha = run_command("git", &["rev-parse", "HEAD"])?;
    let current_task_description = read_trimmed(&run_dir.join(TASK_DESCRIPTION_FILE))?;
    let created_issue_url = read_trimmed(Path::new(CREATED_ISSUE_URL_PATH))?;
    let is_material_change = read_is_material_change(Path::new(IS_MATERIAL_PATH))?;

    let (org_name, repo_name) = match run_command("git", &["remote", "get-url", "origin"]) {
        Ok(remote_url) => parse_repo_info(&remote_url).unzip(),
        Err(error) => {
            warnings.push(format!("Could not resolve repo info: {error:#}"));
            (None, None)
        }
    };

    let provider = resolve_provider(env_non_empty);
    let ForgeStatus { review_request, pipeline } = match provider {
        ForgeProvider::Github => github_status().unwrap_or_else(|error| {
            let message = format!("{error:#}");
            if !message.to_lowercase().contains("no pull requests found for branch") {
                warnings.push(format!("GitHub metadata unavailable: {message}"));
            }
            ForgeStatus::default()
        }),
        ForgeProvider::Gitlab => gitlab_status().unwrap_or_else(|error| {
            warnings.push(format!("GitLab metadata unavailable: {error:#}"));
            ForgeStatus::default()
        }),
        ForgeProvider::None => ForgeStatus::default(),
    };

    Ok(ContainerCodeStatus {
        branch,
        commit_sha,
        head_sha,
        org_name,
        repo_name,
        provider,
        current_task_description,
        created_issue_url,
        is_material_change,
        review_request,
        pipeline,
        warnings,
        updated_at: iso(chrono::Utc::now()),
    })
}

fn run_command(command: &str, args: &[&str]) -> Result<String> {
    let output = Command::new(command)
        .args(args)
        .current_dir(WORKSPACE_DIR)
        .stdin(Stdio::null())
        .output()
        .with_context(|| format!("could not run {command} in {WORKSPACE_DIR}"))?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        bail!("Command failed: {command} {}\n{stderr}", args.join(" "));
    }
    Ok(js_trim(&String::from_utf8_lossy(&output.stdout)).to_owned())
}

fn read_trimmed(path: &Path) -> Result<Option<String>> {
    Ok(read_optional(path)?.map(|raw| js_trim(&raw).to_owned()).filter(|text| !text.is_empty()))
}

fn parse_repo_info(remote_url: &str) -> Option<(String, String)> {
    let path = match remote_url.strip_prefix("git@") {
        Some(ssh) => ssh.split_once(':').filter(|(host, _)| !host.is_empty())?.1,
        None => url_path(remote_url)?,
    };
    let path = path.strip_suffix(".git").unwrap_or(path);
    let mut parts = path.rsplit('/');
    let repo = parts.next()?;
    let org = parts.next()?;
    Some((org.to_owned(), repo.to_owned()))
}

fn url_path(url: &str) -> Option<&str> {
    let (scheme, rest) = url.split_once(':')?;
    let is_scheme = scheme.starts_with(|c: char| c.is_ascii_alphabetic())
        && scheme.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '-' | '.'));
    if !is_scheme {
        return None;
    }
    let path = match rest.strip_prefix("//") {
        Some(authority) => authority.split_once('/').map_or("", |(_, path)| path),
        None => rest.strip_prefix('/').unwrap_or(rest),
    };
    path.split(['?', '#']).next()
}

fn resolve_provider(env: impl Fn(&str) -> Option<String>) -> ForgeProvider {
    match env("CRC_REPO_SOURCE").as_deref() {
        Some("github") => ForgeProvider::Github,
        Some("gitlab") => ForgeProvider::Gitlab,
        _ if env("GITLAB_TOKEN").is_some() => ForgeProvider::Gitlab,
        _ if env("GITHUB_TOKEN").is_some() => ForgeProvider::Github,
        _ => ForgeProvider::None,
    }
}

fn parse_payload<T: DeserializeOwned>(raw: &str, malformed: &'static str) -> Result<T> {
    let payload: Value = parse_json(raw)?;
    T::deserialize(payload).map_err(|error| anyhow!("{malformed}: {error}"))
}

fn github_status() -> Result<ForgeStatus> {
    let fields = "number,title,url,state,isDraft,headRefName,baseRefName,statusCheckRollup";
    map_github_pr(&run_command("gh", &["pr", "view", "--json", fields])?)
}

fn map_github_pr(raw: &str) -> Result<ForgeStatus> {
    let pr: GithubPr = parse_payload(raw, "GitHub CLI returned invalid PR payload")?;
    Ok(ForgeStatus {
        pipeline: map_github_pipeline(&pr.status_check_rollup.unwrap_or_default()),
        review_request: Some(ReviewRequestStatus {
            id: pr.number.to_string(),
            title: pr.title,
            url: pr.url,
            state: pr.state,
            is_draft: pr.is_draft,
            source_branch: pr.head_ref_name,
            target_branch: pr.base_ref_name,
        }),
    })
}

fn map_github_pipeline(checks: &[GithubCheck]) -> Option<PipelineStatus> {
    let states: Vec<String> = checks
        .iter()
        .filter_map(|check| check.state.as_deref())
        .map(str::to_uppercase)
        .filter(|s| !s.is_empty())
        .collect();
    if states.is_empty() {
        return None;
    }
    let any_of = |candidates: &[&str]| states.iter().any(|state| candidates.contains(&state.as_str()));
    let status = if any_of(&FAILURE_STATES) {
        "failed"
    } else if any_of(&RUNNING_STATES) {
        "running"
    } else {
        "success"
    };
    let url = checks.iter().filter_map(|check| check.details_url.clone()).find(|url| !url.is_empty());
    Some(PipelineStatus { status: status.to_owned(), url })
}

fn gitlab_status() -> Result<ForgeStatus> {
    map_gitlab_mr(&run_command("glab", &["mr", "view", "--output", "json"])?)
}

fn map_gitlab_mr(raw: &str) -> Result<ForgeStatus> {
    let mr: GitlabMr = parse_payload(raw, "GitLab CLI returned invalid MR payload")?;
    Ok(ForgeStatus {
        pipeline: mr.head_pipeline.and_then(map_gitlab_pipeline).or_else(|| mr.pipeline.and_then(map_gitlab_pipeline)),
        review_request: Some(ReviewRequestStatus {
            id: mr.iid.to_string(),
            title: mr.title,
            url: mr.web_url,
            state: mr.state,
            is_draft: mr.draft,
            source_branch: mr.source_branch,
            target_branch: mr.target_branch,
        }),
    })
}

fn map_gitlab_pipeline(pipeline: GitlabPipeline) -> Option<PipelineStatus> {
    let present = |url: Option<String>| url.filter(|url| !url.is_empty());
    let url = present(pipeline.web_url).or_else(|| present(pipeline.url));
    pipeline.status.map(|status| PipelineStatus { status, url })
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn names_the_repository_of_every_remote_url_form() {
        for (url, expected) in [
            ("git@github.com:acme/widgets.git", Some(("acme", "widgets"))),
            ("git@gitlab.com:acme/tools/widgets", Some(("tools", "widgets"))),
            ("https://gitlab.com/acme/tools/widgets.git", Some(("tools", "widgets"))),
            ("https://token@github.com/acme/widgets", Some(("acme", "widgets"))),
            ("ssh://git@github.com:22/acme/widgets.git", Some(("acme", "widgets"))),
            ("https://github.com/widgets", None),
            ("https://github.com", None),
            ("/srv/git/widgets.git", None),
            ("", None),
        ] {
            let actual = parse_repo_info(url);
            assert_eq!(actual.as_ref().map(|(org, repo)| (org.as_str(), repo.as_str())), expected, "{url}");
        }
    }

    #[test]
    fn prefers_the_named_repo_source_over_the_tokens() {
        let provider = |vars: &[(&str, &str)]| {
            resolve_provider(|name| vars.iter().find(|(key, _)| *key == name).map(|(_, value)| (*value).to_owned()))
        };
        assert_eq!(provider(&[("CRC_REPO_SOURCE", "github"), ("GITLAB_TOKEN", "t")]), ForgeProvider::Github);
        assert_eq!(provider(&[("CRC_REPO_SOURCE", "gitlab"), ("GITHUB_TOKEN", "t")]), ForgeProvider::Gitlab);
        assert_eq!(provider(&[("GITLAB_TOKEN", "t"), ("GITHUB_TOKEN", "t")]), ForgeProvider::Gitlab);
        assert_eq!(provider(&[("GITHUB_TOKEN", "t")]), ForgeProvider::Github);
        assert_eq!(provider(&[]), ForgeProvider::None);
    }

    #[test]
    fn maps_a_github_pull_request_and_its_checks() {
        let status = |checks: Value| {
            let pr = json!({
                "number": 7, "title": "Fix", "url": "https://github.com/acme/widgets/pull/7", "state": "OPEN",
                "isDraft": false, "headRefName": "fix", "baseRefName": "main", "statusCheckRollup": checks,
            });
            map_github_pr(&pr.to_string()).unwrap()
        };
        let pipeline = |checks: Value| status(checks).pipeline.map(|pipeline| (pipeline.status, pipeline.url));

        assert_eq!(
            json!(status(json!([])).review_request),
            json!({
                "id": "7", "title": "Fix", "url": "https://github.com/acme/widgets/pull/7", "state": "OPEN",
                "isDraft": false, "sourceBranch": "fix", "targetBranch": "main",
            })
        );
        assert_eq!(pipeline(json!([])), None);
        assert_eq!(pipeline(Value::Null), None);
        assert_eq!(pipeline(json!([{ "status": "COMPLETED", "conclusion": "SUCCESS" }])), None);
        assert_eq!(pipeline(json!([{ "state": "success" }])), Some(("success".into(), None)));
        assert_eq!(pipeline(json!([{ "state": "PENDING" }, { "state": "ERROR" }])), Some(("failed".into(), None)));
        assert_eq!(
            pipeline(
                json!([{ "state": "SUCCESS", "detailsUrl": "" }, { "state": "QUEUED", "detailsUrl": "https://ci" }])
            ),
            Some(("running".into(), Some("https://ci".into())))
        );
    }

    #[test]
    fn maps_a_gitlab_merge_request_preferring_its_head_pipeline() {
        let status = |head: Value, latest: Value| {
            let mr = json!({
                "iid": 34, "title": "Fix", "web_url": "https://gitlab.com/acme/widgets/-/merge_requests/34",
                "state": "opened", "draft": true, "source_branch": "fix", "target_branch": "main",
                "head_pipeline": head, "pipeline": latest,
            });
            map_gitlab_mr(&mr.to_string()).unwrap()
        };
        let head = json!({ "status": "running", "web_url": "https://head" });
        let latest = json!({ "status": "failed", "web_url": "", "url": "https://latest" });

        let preferred = status(head, latest.clone());
        assert_eq!(preferred.review_request.unwrap().id, "34");
        assert_eq!(json!(preferred.pipeline), json!({ "status": "running", "url": "https://head" }));
        assert_eq!(json!(status(Value::Null, latest).pipeline), json!({ "status": "failed", "url": "https://latest" }));
        assert_eq!(status(Value::Null, Value::Null).pipeline, None);
    }

    #[test]
    fn refuses_a_forge_payload_of_the_wrong_shape() {
        let error = |result: Result<ForgeStatus>| result.err().unwrap().to_string();
        assert!(error(map_github_pr(r#"{"number":"7"}"#)).starts_with("GitHub CLI returned invalid PR payload"));
        assert!(error(map_gitlab_mr(r#"{"iid":"7"}"#)).starts_with("GitLab CLI returned invalid MR payload"));
    }
}
