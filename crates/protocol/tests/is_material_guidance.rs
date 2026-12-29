use crc_protocol::prompts::*;
use crc_protocol::*;
use serde_json::json;

const INSTRUCTION: &str = "write `true` or `false` (and nothing else) to /run/crc-is-material";

fn review_request() -> RepoReviewRequest {
    serde_json::from_value(json!({
        "id": "34", "reference": "!34", "title": "", "url": "https://gitlab.com/acme/widgets/-/merge_requests/34",
        "body": null, "kind": "merge_request", "state": "open", "sourceBranch": "feature", "targetBranch": "main",
        "fromFork": false, "headSha": "abc", "ciState": "success", "hasConflicts": false, "needsRebase": false,
        "mergeStateKnown": true, "rebaseInProgress": false, "rebaseError": null, "humanApprovedAt": null,
        "hasUnresolvedComments": false, "hasPlaceholderComment": false,
    }))
    .unwrap()
}

#[test]
fn is_given_to_every_agent_that_pushes_code() {
    let work_item: RepoWorkItem = serde_json::from_value(json!({
        "id": "7", "reference": "#7", "title": "Add widgets", "url": "https://gitlab.com/acme/widgets/-/issues/7",
        "body": null, "kind": "issue",
    }))
    .unwrap();
    for prompt in [
        build_task_implement_prompt(&work_item, RepoSource::Gitlab, &[]),
        build_rebase_prompt(&review_request()),
        build_fix_ci_prompt(&review_request()),
        build_review_comments_prompt(&review_request()),
    ] {
        for guidance in [
            INSTRUCTION,
            "substance of the merge request in a way a reviewer who already approved it",
            "If unsure, write `true`. The task is incomplete until that file holds `true` or `false`.",
        ] {
            assert!(prompt.contains(guidance), "{prompt}");
        }
    }
}

#[test]
fn is_not_given_to_agents_that_never_push_code() {
    for prompt in [
        build_review_request_prompt(&review_request(), ReviewNitMode::Threads),
        build_review_request_prompt(&review_request(), ReviewNitMode::Comment),
        build_create_issue_prompt("Add widgets", RepoSource::Gitlab),
    ] {
        assert!(!prompt.contains("crc-is-material"), "{prompt}");
    }
}
