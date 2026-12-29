use crc_protocol::Repo;

use super::*;
use crate::testing::fakes::Op;

fn repo() -> Repo {
    Repo { full_name: "acme/widgets".into(), description: None, private: true, default_branch: Some("main".into()) }
}

#[tokio::test]
async fn lists_github_repositories() {
    let api = Api::new([]);
    api.harness.edit(|world| world.repos = Some(vec![repo()]));
    api.get("/api/github/repos").await.assert(200, json!({ "repos": [repo()] }));
    api.harness.fail(Op::ListRepos, "rate limited");
    api.get("/api/github/repos").await.assert_error(500, "Failed to fetch GitHub repositories");
}

#[tokio::test]
async fn lists_gitlab_repositories_saying_whether_gitlab_is_configured() {
    let api = Api::new([]);
    api.harness.edit(|world| world.repos = Some(vec![repo()]));
    api.get("/api/gitlab/repos").await.assert(200, json!({ "repos": [repo()], "configured": true }));
    api.harness.edit(|world| world.repos = None);
    api.get("/api/gitlab/repos").await.assert(200, json!({ "repos": [], "configured": false }));
    api.harness.fail(Op::ListRepos, "rate limited");
    api.get("/api/gitlab/repos").await.assert_error(500, "Failed to fetch GitLab repositories");
}

#[tokio::test]
async fn lists_a_repositorys_work_items_and_review_requests_defaulting_to_github() {
    let api = Api::new([]);
    api.harness.edit(|world| {
        world.work_items = vec![issue(7)];
        world.snapshot = vec![pull_request(12, "Closes #7")];
    });
    for query in ["repoFullName=acme/widgets", "repoFullName=acme%2Fwidgets&repoSource=gitlab"] {
        api.get(&format!("/api/repo-work-items?{query}")).await.assert(200, json!({ "items": [issue(7)] }));
        api.get(&format!("/api/repo-review-requests?{query}"))
            .await
            .assert(200, json!({ "items": [pull_request(12, "Closes #7")] }));
    }
}

#[tokio::test]
async fn validates_the_queried_repository_and_reports_forge_failures() {
    let api = Api::new([]);
    api.harness.fail(Op::ListWorkItems, "rate limited");
    api.harness.fail(Op::ListReviewRequests, "rate limited");
    for (path, failure) in [
        ("/api/repo-work-items", "Failed to fetch repository work items"),
        ("/api/repo-review-requests", "Failed to fetch repository review requests"),
    ] {
        for (query, error) in [
            ("", "repoFullName is required"),
            ("repoFullName=&repoSource=svn", "repoFullName is required"),
            ("repoFullName=a/b&repoFullName=c/d", "repoFullName is required"),
            ("repoFullName=a/b&repoSource=svn", "repoSource must be 'github' or 'gitlab'"),
            ("repoFullName=widgets", "GitHub repoFullName must be in owner/repo format"),
            ("repoFullName=widgets&repoSource=gitlab", "GitLab repoFullName must be in namespace/repo format"),
        ] {
            api.get(&format!("{path}?{query}")).await.assert_error(400, error);
        }
        api.get(&format!("{path}?repoFullName=a/b")).await.assert_error(500, failure);
    }
}
