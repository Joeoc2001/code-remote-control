use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::sync::Arc;

use anyhow::{Context, anyhow, bail};
use async_trait::async_trait;
use chrono::TimeDelta;
use crc_protocol::time::{Instant, parse_iso};
use crc_protocol::{
    AppEvent, ClaudeOauth, ContainerCodeStatus, GitConfig, InstanceStatus, ManagedContainer, QuickPrompt, Repo,
    RepoRef, RepoReviewRequest, RepoSource, RepoWorkItem, ResolvedAgent, ResolvedConfigFile, ResolvedEnvironmentConfig,
    ReviewRequestCiState, Task, TerminalSize, WatchedRepo,
};
use futures_util::{StreamExt, stream};
use indexmap::IndexMap;
use parking_lot::Mutex;
use tempfile::TempDir;
use tokio::sync::mpsc::UnboundedReceiver;

use crate::agents::{
    AgentRuntime, ContainerHost, CreateContainerOptions, LogLines, MetadataServerError, TaskContainer, TaskSpawn,
    TerminalAttachment,
};
use crate::clock::Clock;
use crate::event_bus::EventBus;
use crate::forge::{Forge, Forges, RestackTarget, ReviewRequestApproval};
use crate::tasks::Deps;
use crate::tasks::quick_prompt_store::QuickPromptStore;
use crate::tasks::scheduler::run_task_scheduler_tick;
use crate::tasks::store::TaskStore;
use crate::tasks::watched_repo_store::WatchedRepoStore;
use crate::testing::fixtures;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Op {
    LoadConfigurations,
    GetContainer,
    CreateContainer,
    ListTaskContainers,
    RemoveContainer,
    GetContainerLogTail,
    FetchInstanceStatus,
    FetchCodeStatus,
    PokeAgent,
    ListContainers,
    PullLatestImage,
    OpenLogLines,
    ListRepos,
    ListWorkItems,
    ListReviewRequests,
    ListApprovals,
    GetReviewRequest,
    GetClosingReferences,
    GetDiffHash,
    Rebase,
    Approve,
    Unapprove,
    Merge,
    Retarget,
    GetDefaultBranch,
    GetBranchSha,
    HaveSameTree,
    RestackOnto,
}

#[derive(Clone, Debug)]
pub struct Created {
    pub config_name: String,
    pub repo_full_name: String,
    pub prompt: String,
    pub spawn: TaskSpawn,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Launched {
    pub config_name: String,
    pub repo: RepoRef,
    pub prompt: Option<String>,
    pub pull_image: bool,
}

pub type Hook = Arc<dyn Fn(&Deps) + Send + Sync>;

pub struct SimulatedForge {
    pub settles_retargets: bool,
    pub settles_restacks: bool,
    pub conflicts_after_merge: bool,
    pub restack_dismisses_approval: bool,
    pub refuses_merge: fn(&RepoReviewRequest) -> bool,
    pub carrying_merged_commits: HashSet<String>,
}

impl Default for SimulatedForge {
    fn default() -> Self {
        SimulatedForge {
            settles_retargets: true,
            settles_restacks: true,
            conflicts_after_merge: false,
            restack_dismisses_approval: false,
            refuses_merge: |_| false,
            carrying_merged_commits: HashSet::new(),
        }
    }
}

pub struct WorldState {
    pub simulated: Option<SimulatedForge>,
    pub now: Instant,
    pub config_file: ResolvedConfigFile,
    pub errors: HashMap<Op, String>,
    pub list_error_for: Option<String>,
    hooks: HashMap<Op, Hook>,
    deps: Option<Deps>,

    pub containers: IndexMap<String, ManagedContainer>,
    pub task_containers: Vec<TaskContainer>,
    pub instance_status: HashMap<String, InstanceStatus>,
    pub code_status: HashMap<String, ContainerCodeStatus>,
    pub log_tail: String,
    pub log_batches: Vec<Result<Vec<String>, String>>,
    pub metadata_status: Option<u16>,
    pub refused_prompts: HashMap<String, String>,
    pub unremovable: HashMap<String, String>,

    pub snapshot: Vec<RepoReviewRequest>,
    pub single_items: HashMap<String, RepoReviewRequest>,
    pub repos: Option<Vec<Repo>>,
    pub work_items: Vec<RepoWorkItem>,
    pub approvals: Vec<ReviewRequestApproval>,
    pub closing_references: Vec<String>,
    pub diff_hash: Option<String>,
    pub main_tip_sha: String,
    pub merge_changes_tree: bool,
    pub trees: HashMap<String, String>,
    pub forge_approved_at: HashMap<String, String>,

    pub created: Vec<Created>,
    pub launched: Vec<Launched>,
    pub image_pulls: usize,
    pub logs_opened: Vec<String>,
    pub status_fetches: Vec<String>,
    pub removed: Vec<String>,
    pub pokes: Vec<(String, String)>,
    pub rebased: Vec<String>,
    pub merged: Vec<String>,
    pub retargeted: Vec<(String, String)>,
    pub restacked: Vec<(String, String, String)>,
    pub approved: Vec<(String, String)>,
    pub unapproved: Vec<String>,
    pub tree_comparisons: Vec<(String, String)>,
    pub diff_hash_fetches: Vec<String>,
    pub closing_reference_fetches: Vec<(String, String)>,
    pub review_request_listings: Vec<String>,
    pub single_fetches: Vec<String>,
    pub approval_listings: Vec<(RepoSource, String, Vec<String>)>,
}

impl WorldState {
    fn tree_of(&self, sha: &str) -> String {
        self.trees.get(sha).cloned().unwrap_or_else(|| sha.to_string())
    }

    pub fn open_item(&mut self, id: &str) -> &mut RepoReviewRequest {
        self.snapshot.iter_mut().find(|item| item.id == id).unwrap_or_else(|| panic!("#{id} is not open"))
    }
}

pub fn config_file() -> ResolvedConfigFile {
    let oauth = ClaudeOauth {
        access_token: "token".into(),
        refresh_token: None,
        expires_at: None,
        scopes: None,
        subscription_type: None,
    };
    ResolvedConfigFile {
        git: GitConfig { email: "bot@example.com".into(), username: "bot".into() },
        gitlab_url: None,
        merge_method: None,
        configurations: vec![ResolvedEnvironmentConfig {
            name: "default".into(),
            env: None,
            docker: None,
            agent: ResolvedAgent::Claude { oauth, claude: None },
        }],
    }
}

pub struct World {
    pub state: Mutex<WorldState>,
}

impl World {
    fn enter(&self, op: Op) -> anyhow::Result<()> {
        let (hook, deps, error) = {
            let state = self.state.lock();
            (state.hooks.get(&op).cloned(), state.deps.clone(), state.errors.get(&op).cloned())
        };
        if let (Some(hook), Some(deps)) = (hook, deps) {
            hook(&deps);
        }
        error.map_or(Ok(()), |error| Err(anyhow!(error)))
    }

    fn fetch_metadata(&self, name: &str, path: &'static str) -> anyhow::Result<()> {
        let mut state = self.state.lock();
        state.status_fetches.push(format!("{name}{path}"));
        state.metadata_status.map_or(Ok(()), |status| Err(MetadataServerError { status, path }.into()))
    }
}

impl Clock for World {
    fn now(&self) -> Instant {
        self.state.lock().now
    }
}

struct FakeForge {
    world: Arc<World>,
    source: RepoSource,
}

struct FakeForges(Arc<World>);

#[async_trait]
impl Forges for FakeForges {
    async fn list_repos(&self, _source: RepoSource) -> anyhow::Result<Option<Vec<Repo>>> {
        self.0.enter(Op::ListRepos)?;
        Ok(self.0.state.lock().repos.clone())
    }

    fn get(&self, source: RepoSource) -> Arc<dyn Forge> {
        Arc::new(FakeForge { world: self.0.clone(), source })
    }
}

#[async_trait]
impl AgentRuntime for World {
    async fn load_configurations(&self) -> anyhow::Result<Arc<ResolvedConfigFile>> {
        self.enter(Op::LoadConfigurations)?;
        Ok(Arc::new(self.state.lock().config_file.clone()))
    }

    async fn get_container(&self, id: &str) -> anyhow::Result<Option<ManagedContainer>> {
        self.enter(Op::GetContainer)?;
        Ok(self.state.lock().containers.get(id).cloned())
    }

    async fn create_container(
        &self,
        _configs: &ResolvedConfigFile,
        config: &ResolvedEnvironmentConfig,
        repo: &RepoRef,
        options: CreateContainerOptions,
    ) -> anyhow::Result<ManagedContainer> {
        self.enter(Op::CreateContainer)?;
        let mut state = self.state.lock();
        let id = format!("abcd00000000000{}", state.created.len() + state.launched.len());
        let CreateContainerOptions { initial_prompt, pull_image, task } = options;
        match task {
            Some(spawn) => state.created.push(Created {
                config_name: config.name.clone(),
                repo_full_name: repo.repo_full_name.clone(),
                prompt: initial_prompt.context("the scheduler always prompts")?,
                spawn,
            }),
            None => {
                if let Some(error) = initial_prompt.as_ref().and_then(|prompt| state.refused_prompts.get(prompt)) {
                    bail!("{error}");
                }
                state.launched.push(Launched {
                    config_name: config.name.clone(),
                    repo: repo.clone(),
                    prompt: initial_prompt,
                    pull_image,
                });
            }
        }
        let container = fixtures::container(&id, &format!("crc-spawned-{id}"), "running");
        state.containers.insert(id, container.clone());
        Ok(container)
    }

    async fn list_task_containers(&self) -> anyhow::Result<Vec<TaskContainer>> {
        self.enter(Op::ListTaskContainers)?;
        let state = self.state.lock();
        let present = |listed: &&TaskContainer| state.containers.contains_key(&listed.container.id);
        Ok(state.task_containers.iter().filter(present).cloned().collect())
    }

    async fn remove_container(&self, id: &str) -> anyhow::Result<()> {
        self.enter(Op::RemoveContainer)?;
        let mut state = self.state.lock();
        if let Some(error) = state.unremovable.get(id) {
            bail!("{error}");
        }
        state.removed.push(id.to_string());
        state.containers.shift_remove(id);
        Ok(())
    }

    async fn remove_container_if_present(&self, id: &str) -> anyhow::Result<()> {
        self.remove_container(id).await
    }

    async fn get_container_log_tail(&self, _id: &str) -> anyhow::Result<String> {
        self.enter(Op::GetContainerLogTail)?;
        Ok(self.state.lock().log_tail.clone())
    }

    async fn fetch_instance_status(&self, name: &str) -> anyhow::Result<InstanceStatus> {
        self.enter(Op::FetchInstanceStatus)?;
        self.fetch_metadata(name, "/api/instance-status")?;
        let status = self.state.lock().instance_status.get(name).cloned();
        status.with_context(|| format!("No instance status stubbed for {name}"))
    }

    async fn fetch_code_status(&self, name: &str) -> anyhow::Result<ContainerCodeStatus> {
        self.enter(Op::FetchCodeStatus)?;
        self.fetch_metadata(name, "/api/code-status")?;
        let status = self.state.lock().code_status.get(name).cloned();
        status.with_context(|| format!("No code status stubbed for {name}"))
    }

    async fn poke_agent(&self, container_id: &str, message: &str) -> anyhow::Result<()> {
        self.enter(Op::PokeAgent)?;
        self.state.lock().pokes.push((container_id.to_string(), message.to_string()));
        Ok(())
    }
}

#[async_trait]
impl ContainerHost for World {
    async fn list_containers(&self) -> anyhow::Result<Vec<ManagedContainer>> {
        self.enter(Op::ListContainers)?;
        Ok(self.state.lock().containers.values().cloned().collect())
    }

    async fn pull_latest_image(&self) -> anyhow::Result<()> {
        self.state.lock().image_pulls += 1;
        self.enter(Op::PullLatestImage)
    }

    async fn open_log_lines(&self, id: &str) -> anyhow::Result<LogLines> {
        self.enter(Op::OpenLogLines)?;
        let mut state = self.state.lock();
        state.logs_opened.push(id.to_string());
        let batches: Vec<_> =
            state.log_batches.iter().cloned().map(|batch| batch.map_err(|err| anyhow!(err))).collect();
        Ok(stream::iter(batches).boxed())
    }

    async fn attach_terminal(&self, id: &str, _size: TerminalSize) -> anyhow::Result<TerminalAttachment> {
        bail!("No terminal stubbed for {id}")
    }
}

#[async_trait]
impl Forge for FakeForge {
    async fn list_work_items(&self, _repo: &str) -> anyhow::Result<Vec<RepoWorkItem>> {
        self.world.enter(Op::ListWorkItems)?;
        Ok(self.world.state.lock().work_items.clone())
    }

    async fn list_review_requests(&self, repo: &str) -> anyhow::Result<Vec<RepoReviewRequest>> {
        self.world.state.lock().review_request_listings.push(repo.to_string());
        self.world.enter(Op::ListReviewRequests)?;
        let state = self.world.state.lock();
        if state.list_error_for.as_deref() == Some(repo) {
            return Err(anyhow!("listing {repo} failed"));
        }
        let mut snapshot = state.snapshot.clone();
        for item in &mut snapshot {
            if let Some(approved_at) = state.forge_approved_at.get(&item.id) {
                item.human_approved_at = Some(approved_at.clone());
            }
        }
        Ok(snapshot)
    }

    async fn list_approvals(&self, repo: &str, ids: &[String]) -> anyhow::Result<Vec<ReviewRequestApproval>> {
        self.world.state.lock().approval_listings.push((self.source, repo.to_string(), ids.to_vec()));
        self.world.enter(Op::ListApprovals)?;
        let state = self.world.state.lock();
        Ok(state.approvals.iter().filter(|approval| ids.contains(&approval.id)).cloned().collect())
    }

    async fn get_review_request(&self, _repo: &str, id: &str) -> anyhow::Result<RepoReviewRequest> {
        self.world.state.lock().single_fetches.push(id.to_string());
        self.world.enter(Op::GetReviewRequest)?;
        let mut state = self.world.state.lock();
        if state.simulated.is_some() {
            return Ok(state.open_item(id).clone());
        }
        let item = state.single_items.get(id).cloned();
        item.with_context(|| format!("No single-item fetch stubbed for {id}"))
    }

    async fn get_closing_work_item_references(&self, repo: &str, id: &str) -> anyhow::Result<Vec<String>> {
        self.world.state.lock().closing_reference_fetches.push((repo.to_string(), id.to_string()));
        self.world.enter(Op::GetClosingReferences)?;
        Ok(self.world.state.lock().closing_references.clone())
    }

    async fn get_diff_hash(&self, _repo: &str, id: &str) -> anyhow::Result<Option<String>> {
        self.world.state.lock().diff_hash_fetches.push(id.to_string());
        self.world.enter(Op::GetDiffHash)?;
        Ok(self.world.state.lock().diff_hash.clone())
    }

    async fn rebase(&self, _repo: &str, id: &str) -> anyhow::Result<()> {
        self.world.enter(Op::Rebase)?;
        self.world.state.lock().rebased.push(id.to_string());
        Ok(())
    }

    async fn approve(&self, _repo: &str, id: &str, head_sha: &str) -> anyhow::Result<()> {
        self.world.enter(Op::Approve)?;
        let mut state = self.world.state.lock();
        state.approved.push((id.to_string(), head_sha.to_string()));
        state.forge_approved_at.insert(id.to_string(), fixtures::NOW.to_string());
        if state.simulated.is_some() {
            state.open_item(id).human_approved_at = Some(fixtures::NOW.to_string());
        }
        Ok(())
    }

    async fn unapprove(&self, _repo: &str, id: &str) -> anyhow::Result<()> {
        self.world.enter(Op::Unapprove)?;
        let mut state = self.world.state.lock();
        state.unapproved.push(id.to_string());
        state.forge_approved_at.remove(id);
        Ok(())
    }

    async fn merge(&self, _repo: &str, id: &str) -> anyhow::Result<String> {
        self.world.enter(Op::Merge)?;
        let mut state = self.world.state.lock();
        if let Some(refuses_merge) = state.simulated.as_ref().map(|simulated| simulated.refuses_merge)
            && refuses_merge(state.open_item(id))
        {
            return Err(anyhow!("branch is not up to date"));
        }
        state.merged.push(id.to_string());
        let merge_sha = format!("merge-of-{id}");
        let merged_head = state.snapshot.iter().find(|item| item.id == id).map(|item| item.head_sha.clone());
        if let Some(head) = merged_head.filter(|_| !state.merge_changes_tree) {
            let tree = state.tree_of(&head);
            state.trees.insert(merge_sha.clone(), tree);
        }
        let WorldState { simulated, snapshot, main_tip_sha, .. } = &mut *state;
        if let Some(simulated) = simulated {
            snapshot.retain(|item| item.id != id);
            simulated.carrying_merged_commits.extend(snapshot.iter().map(|item| item.id.clone()));
            main_tip_sha.clone_from(&merge_sha);
        }
        Ok(merge_sha)
    }

    async fn retarget(&self, _repo: &str, id: &str, branch: &str) -> anyhow::Result<()> {
        self.world.enter(Op::Retarget)?;
        let mut state = self.world.state.lock();
        state.retargeted.push((id.to_string(), branch.to_string()));
        if let Some(simulated) = &state.simulated {
            let settles = simulated.settles_retargets;
            let conflicts =
                simulated.conflicts_after_merge && branch == "main" && simulated.carrying_merged_commits.contains(id);
            let item = state.open_item(id);
            item.target_branch = branch.to_string();
            item.merge_state_known = settles;
            item.has_conflicts |= conflicts;
            item.needs_rebase |= conflicts;
        }
        Ok(())
    }

    async fn get_default_branch(&self, _repo: &str) -> anyhow::Result<String> {
        self.world.enter(Op::GetDefaultBranch)?;
        Ok("main".to_string())
    }

    async fn get_branch_sha(&self, _repo: &str, _branch: &str) -> anyhow::Result<String> {
        self.world.enter(Op::GetBranchSha)?;
        Ok(self.world.state.lock().main_tip_sha.clone())
    }

    async fn have_same_tree(&self, _repo: &str, sha_a: &str, sha_b: &str) -> anyhow::Result<bool> {
        self.world.state.lock().tree_comparisons.push((sha_a.to_string(), sha_b.to_string()));
        self.world.enter(Op::HaveSameTree)?;
        let state = self.world.state.lock();
        Ok(state.tree_of(sha_a) == state.tree_of(sha_b))
    }

    async fn restack_onto(&self, _repo: &str, id: &str, target: RestackTarget<'_>) -> anyhow::Result<String> {
        self.world.enter(Op::RestackOnto)?;
        let mut state = self.world.state.lock();
        state.restacked.push((id.to_string(), target.head_sha.to_string(), target.onto_sha.to_string()));
        let restacked_sha = format!("restack-{}-of-{id}", state.restacked.len());
        let tree = state.tree_of(target.head_sha);
        state.trees.insert(restacked_sha.clone(), tree);
        assert!(state.simulated.is_none() || state.main_tip_sha == target.onto_sha);
        if let Some(simulated) = &mut state.simulated {
            simulated.carrying_merged_commits.remove(id);
            let (settles, dismisses) = (simulated.settles_restacks, simulated.restack_dismisses_approval);
            let item = state.open_item(id);
            assert_eq!(item.head_sha, target.head_sha);
            item.head_sha.clone_from(&restacked_sha);
            item.has_conflicts = false;
            item.needs_rebase = false;
            item.ci_state = ReviewRequestCiState::Running;
            item.merge_state_known = settles;
            if dismisses {
                item.human_approved_at = None;
            }
        }
        Ok(restacked_sha)
    }
}

pub struct Harness {
    pub deps: Deps,
    pub world: Arc<World>,
    pub state_dir: TempDir,
    events: Mutex<UnboundedReceiver<AppEvent>>,
}

impl Harness {
    pub fn new(tasks: impl IntoIterator<Item = Task>) -> Self {
        let state_dir = tempfile::tempdir().unwrap();
        Self::in_dir(state_dir, tasks)
    }

    pub fn in_dir(state_dir: TempDir, tasks: impl IntoIterator<Item = Task>) -> Self {
        let world = Arc::new(World {
            state: Mutex::new(WorldState {
                simulated: None,
                now: parse_iso(fixtures::NOW).unwrap(),
                config_file: config_file(),
                errors: HashMap::new(),
                list_error_for: None,
                hooks: HashMap::new(),
                deps: None,
                containers: IndexMap::new(),
                task_containers: Vec::new(),
                instance_status: HashMap::new(),
                code_status: HashMap::new(),
                log_tail: "captured log tail".into(),
                log_batches: Vec::new(),
                metadata_status: None,
                refused_prompts: HashMap::new(),
                unremovable: HashMap::new(),
                snapshot: Vec::new(),
                single_items: HashMap::new(),
                repos: Some(Vec::new()),
                work_items: Vec::new(),
                approvals: Vec::new(),
                closing_references: Vec::new(),
                diff_hash: Some("diff-hash-1".into()),
                main_tip_sha: "main-tip".into(),
                merge_changes_tree: false,
                trees: HashMap::new(),
                forge_approved_at: HashMap::new(),
                created: Vec::new(),
                launched: Vec::new(),
                image_pulls: 0,
                logs_opened: Vec::new(),
                status_fetches: Vec::new(),
                removed: Vec::new(),
                pokes: Vec::new(),
                rebased: Vec::new(),
                merged: Vec::new(),
                retargeted: Vec::new(),
                restacked: Vec::new(),
                approved: Vec::new(),
                unapproved: Vec::new(),
                tree_comparisons: Vec::new(),
                diff_hash_fetches: Vec::new(),
                closing_reference_fetches: Vec::new(),
                review_request_listings: Vec::new(),
                single_fetches: Vec::new(),
                approval_listings: Vec::new(),
            }),
        });
        let bus = Arc::new(EventBus::default());
        let deps = Self::deps_in(state_dir.path(), &world, &bus);
        tasks.into_iter().for_each(|task| deps.store.insert(task));
        world.state.lock().deps = Some(deps.clone());
        let events = Mutex::new(bus.subscribe());
        Harness { deps, world, state_dir, events }
    }

    fn deps_in(state_dir: &Path, world: &Arc<World>, bus: &Arc<EventBus>) -> Deps {
        Deps {
            store: Arc::new(TaskStore::open(state_dir, bus.clone()).unwrap()),
            quick_prompts: Arc::new(QuickPromptStore::open(state_dir, bus.clone()).unwrap()),
            watched_repos: Arc::new(WatchedRepoStore::open(state_dir, bus.clone()).unwrap()),
            forges: Arc::new(FakeForges(world.clone())),
            agents: world.clone(),
            clock: world.clone(),
        }
    }

    pub fn with(self, configure: impl FnOnce(&mut WorldState)) -> Self {
        self.edit(configure);
        self
    }

    pub fn edit(&self, configure: impl FnOnce(&mut WorldState)) {
        configure(&mut self.world.state.lock());
    }

    pub fn read<R>(&self, look: impl FnOnce(&WorldState) -> R) -> R {
        look(&self.world.state.lock())
    }

    pub fn during(&self, op: Op, act: impl Fn(&Deps) + Send + Sync + 'static) {
        self.world.state.lock().hooks.insert(op, Arc::new(act));
    }

    pub fn fail(&self, op: Op, message: &str) {
        self.world.state.lock().errors.insert(op, message.to_string());
    }

    pub fn recover(&self, op: Op) {
        self.world.state.lock().errors.remove(&op);
    }

    pub fn advance(&self, by: TimeDelta) {
        self.world.state.lock().now += by;
    }

    pub async fn tick(&self) {
        run_task_scheduler_tick(&self.deps).await.unwrap();
    }

    pub async fn tick_after_cooldown(&self) {
        self.edit(|world| {
            world.now = parse_iso(fixtures::NOW).unwrap() + TimeDelta::milliseconds(crc_protocol::RELEASE_COOLDOWN_MS);
        });
        self.tick().await;
    }

    pub fn task(&self, id: &str) -> Task {
        self.deps.store.get(id).unwrap_or_else(|| panic!("task {id} is gone"))
    }

    pub fn only_task(&self) -> Task {
        let mut tasks = self.deps.store.list();
        assert_eq!(tasks.len(), 1);
        tasks.remove(0)
    }

    pub fn events(&self) -> Vec<AppEvent> {
        let mut events = self.events.lock();
        std::iter::from_fn(|| events.try_recv().ok()).collect()
    }

    pub fn task_broadcasts(&self) -> Vec<Task> {
        self.events()
            .into_iter()
            .filter_map(|event| match event {
                AppEvent::TaskUpdated(task) => Some(*task),
                _ => None,
            })
            .collect()
    }

    pub fn prompt(&self, id: &str) -> QuickPrompt {
        self.deps.quick_prompts.get(id).unwrap_or_else(|| panic!("quick-prompt {id} is gone"))
    }

    pub fn watch(&self, id: &str) -> WatchedRepo {
        self.deps.watched_repos.get(id).unwrap_or_else(|| panic!("watched repo {id} is gone"))
    }
}
