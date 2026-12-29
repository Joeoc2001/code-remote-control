use std::sync::Arc;

use async_trait::async_trait;
use crc_protocol::{Repo, RepoReviewRequest, RepoSource, RepoWorkItem};

use github::GithubForge;
use gitlab::GitlabForge;

pub mod body;
mod diff_hash;
pub mod github;
pub mod gitlab;
pub mod http;
pub mod mentions;
mod timestamp;

#[cfg(test)]
mod http_tests;
#[cfg(test)]
mod stub;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ReviewRequestApproval {
    pub id: String,
    pub reference: String,
    pub head_sha: String,
    pub from_fork: bool,
    pub human_approved_at: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RestackTarget<'a> {
    pub head_sha: &'a str,
    pub onto_sha: &'a str,
}

#[async_trait]
pub trait Forge: Send + Sync {
    async fn list_work_items(&self, repo: &str) -> anyhow::Result<Vec<RepoWorkItem>>;
    async fn list_review_requests(&self, repo: &str) -> anyhow::Result<Vec<RepoReviewRequest>>;
    async fn list_approvals(&self, repo: &str, ids: &[String]) -> anyhow::Result<Vec<ReviewRequestApproval>>;
    async fn get_review_request(&self, repo: &str, id: &str) -> anyhow::Result<RepoReviewRequest>;
    async fn get_closing_work_item_references(&self, repo: &str, id: &str) -> anyhow::Result<Vec<String>>;
    async fn get_diff_hash(&self, repo: &str, id: &str) -> anyhow::Result<Option<String>>;
    async fn rebase(&self, repo: &str, id: &str) -> anyhow::Result<()>;
    async fn approve(&self, repo: &str, id: &str, head_sha: &str) -> anyhow::Result<()>;
    async fn unapprove(&self, repo: &str, id: &str) -> anyhow::Result<()>;
    async fn merge(&self, repo: &str, id: &str) -> anyhow::Result<String>;
    async fn retarget(&self, repo: &str, id: &str, branch: &str) -> anyhow::Result<()>;
    async fn get_default_branch(&self, repo: &str) -> anyhow::Result<String>;
    async fn get_branch_sha(&self, repo: &str, branch: &str) -> anyhow::Result<String>;
    async fn have_same_tree(&self, repo: &str, sha_a: &str, sha_b: &str) -> anyhow::Result<bool>;
    async fn restack_onto(&self, repo: &str, id: &str, target: RestackTarget<'_>) -> anyhow::Result<String>;
}

#[async_trait]
pub trait Forges: Send + Sync {
    fn get(&self, source: RepoSource) -> Arc<dyn Forge>;
    async fn list_repos(&self, source: RepoSource) -> anyhow::Result<Option<Vec<Repo>>>;
}

pub struct HttpForges {
    github: Arc<GithubForge>,
    gitlab: Arc<GitlabForge>,
}

impl HttpForges {
    pub fn new(github: GithubForge, gitlab: GitlabForge) -> Self {
        HttpForges { github: Arc::new(github), gitlab: Arc::new(gitlab) }
    }
}

#[async_trait]
impl Forges for HttpForges {
    fn get(&self, source: RepoSource) -> Arc<dyn Forge> {
        match source {
            RepoSource::Github => self.github.clone(),
            RepoSource::Gitlab => self.gitlab.clone(),
        }
    }

    async fn list_repos(&self, source: RepoSource) -> anyhow::Result<Option<Vec<Repo>>> {
        match source {
            RepoSource::Github => self.github.list_repos().await.map(Some),
            RepoSource::Gitlab if self.gitlab.is_configured() => self.gitlab.list_repos().await.map(Some),
            RepoSource::Gitlab => Ok(None),
        }
    }
}
