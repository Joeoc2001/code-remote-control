use anyhow::bail;
use crc_protocol::time::parse_ms;
use crc_protocol::{
    ContainerCodeStatus, RepoReviewRequest, Task, TaskPhase, TaskReviewRequestRef, TaskStep, WatchedRepo,
};
use indexmap::{IndexMap, IndexSet};

use crate::tasks::Deps;
use crate::tasks::new_task::{TaskOrigin, find_missing_config, make_new_task};
use crate::tasks::review_request_link::{capture_provisional_link, mentions_work_item_of, references_review_request};
use crate::tasks::scheduler::TickLookups;
use crate::tasks::watched_repo_store::repo_of;

pub const WATCH_SETTLE_MS: i64 = 90_000;

struct LiveAgent {
    task_id: String,
    code_status: Option<ContainerCodeStatus>,
}

fn tasks_in_repo(deps: &Deps, watch: &WatchedRepo) -> Vec<Task> {
    let repo = repo_of(watch);
    deps.store.list().into_iter().filter(|task| task.is_in(&repo)).collect()
}

fn is_implementing(task: &Task) -> bool {
    task.active_step == Some(TaskStep::Implement)
}

fn may_still_open_review_request(task: &Task) -> bool {
    task.phase != TaskPhase::Merged && (task.review_request.is_none() || is_implementing(task))
}

fn has_provisional_link(task: &Task, candidate: &RepoReviewRequest) -> bool {
    is_implementing(task)
        && task.review_request.as_ref().is_some_and(|linked| linked.id == candidate.id)
        && !mentions_work_item_of(candidate, task)
}

fn is_handled(candidate: &RepoReviewRequest, tasks: &[Task]) -> bool {
    candidate.from_fork
        || tasks
            .iter()
            .any(|task| references_review_request(task, &candidate.id) && !has_provisional_link(task, candidate))
}

fn may_belong_to_task(candidate: &RepoReviewRequest, tasks: &[Task]) -> bool {
    tasks.iter().any(|task| {
        references_review_request(task, &candidate.id)
            || (may_still_open_review_request(task)
                && (task.phase == TaskPhase::Spawning || mentions_work_item_of(candidate, task)))
    })
}

async fn inspect_live_agents(deps: &Deps, watch: &WatchedRepo) -> anyhow::Result<Vec<LiveAgent>> {
    let mut agents = Vec::new();
    for task in tasks_in_repo(deps, watch).into_iter().filter(may_still_open_review_request) {
        let Some(container_id) = &task.active_container_id else { continue };
        let Some(container) = deps.agents.get_container(container_id).await? else { continue };
        let code_status = match container.status.as_str() {
            "restarting" => None,
            "running" => match deps.agents.fetch_code_status(&container.name).await {
                Ok(code_status) => Some(code_status),
                Err(err) => {
                    eprintln!(
                        "Watched repo {}: could not tell which PR/MR task {}'s agent holds, waiting: {err:?}",
                        watch.id, task.id
                    );
                    None
                }
            },
            _ => continue,
        };
        agents.push(LiveAgent { task_id: task.id, code_status });
    }
    Ok(agents)
}

fn capture_agent_link(deps: &Deps, agent: &LiveAgent) {
    if let Some(code_status) = &agent.code_status
        && deps.store.get(&agent.task_id).is_some_and(|task| is_implementing(&task))
    {
        capture_provisional_link(deps, &agent.task_id, code_status);
    }
}

fn may_belong_to_agent(candidate: &RepoReviewRequest, agent: &LiveAgent) -> bool {
    agent.code_status.as_ref().is_none_or(|status| {
        status.review_request.as_ref().is_some_and(|held| held.id == candidate.id)
            || status.branch == candidate.source_branch
    })
}

fn record_open_review_requests(
    deps: &Deps,
    watch: &WatchedRepo,
    open: Vec<RepoReviewRequest>,
) -> anyhow::Result<Vec<RepoReviewRequest>> {
    let now = deps.now();
    let now_iso = deps.now_iso();
    let tasks = tasks_in_repo(deps, watch);
    let (handled, pending): (Vec<_>, Vec<_>) = open
        .into_iter()
        .partition(|candidate| watch.seen_review_request_ids.contains(&candidate.id) || is_handled(candidate, &tasks));
    let pending_since: IndexMap<String, String> = pending
        .iter()
        .map(|candidate| {
            let since = watch.pending_since.get(&candidate.id).unwrap_or(&now_iso).clone();
            (candidate.id.clone(), since)
        })
        .collect();
    let handled_ids: IndexSet<String> = handled.into_iter().map(|candidate| candidate.id).collect();
    let mut settled = Vec::new();
    for candidate in pending {
        let since = parse_ms(&pending_since[&candidate.id]).map_err(anyhow::Error::msg)?;
        if now.timestamp_millis() - since >= WATCH_SETTLE_MS {
            settled.push(candidate);
        }
    }
    deps.watched_repos.update(&watch.id, |watch| {
        watch.seen_review_request_ids = handled_ids.into_iter().collect();
        watch.pending_since = pending_since;
        watch.last_checked_at = Some(now_iso);
    });
    Ok(settled)
}

fn spawn_watched_task(deps: &Deps, watch: &WatchedRepo, candidate: RepoReviewRequest) {
    let RepoReviewRequest { id, url, source_branch, .. } = candidate;
    let origin = TaskOrigin::WatchedReviewRequest {
        review_request: TaskReviewRequestRef { id: id.clone(), url, source_branch },
        watched_repo_id: watch.id.clone(),
    };
    deps.store.insert(make_new_task(&repo_of(watch), watch.config_by_step.clone(), origin, deps.now()));
    deps.watched_repos.update(&watch.id, |watch| {
        watch.pending_since.shift_remove(&id);
        watch.seen_review_request_ids.push(id);
    });
}

fn active_watch(deps: &Deps, id: &str) -> Option<WatchedRepo> {
    deps.watched_repos.get(id).filter(|watch| !watch.paused)
}

async fn check_watched_repo(deps: &Deps, id: &str, lookups: &mut TickLookups) -> anyhow::Result<()> {
    let Some(watched) = active_watch(deps, id) else { return Ok(()) };
    let open = lookups.open_review_requests(deps, &repo_of(&watched)).await?;
    let Some(watch) = active_watch(deps, id) else { return Ok(()) };

    let settled = record_open_review_requests(deps, &watch, open)?;
    if settled.is_empty() {
        return Ok(());
    }

    let agents = inspect_live_agents(deps, &watch).await?;
    agents.iter().for_each(|agent| capture_agent_link(deps, agent));
    let unclaimed: Vec<_> = settled
        .into_iter()
        .filter(|candidate| !agents.iter().any(|agent| may_belong_to_agent(candidate, agent)))
        .collect();
    if unclaimed.is_empty() {
        return Ok(());
    }

    let config_names = lookups.config_names(deps).await?;
    for candidate in unclaimed {
        let Some(current) = active_watch(deps, id) else { return Ok(()) };
        if may_belong_to_task(&candidate, &tasks_in_repo(deps, &current)) {
            continue;
        }
        if let Some(missing) = find_missing_config(current.config_by_step.iter(), &config_names) {
            bail!("{missing}; choose another configuration for this watched repository");
        }
        spawn_watched_task(deps, &current, candidate);
    }
    Ok(())
}

pub async fn check_watched_repos(deps: &Deps, lookups: &mut TickLookups) {
    for WatchedRepo { id, .. } in deps.watched_repos.list() {
        match check_watched_repo(deps, &id, lookups).await {
            Ok(()) => {
                if active_watch(deps, &id).is_some_and(|watch| watch.error.is_some()) {
                    deps.watched_repos.update(&id, |watch| watch.error = None);
                }
            }
            Err(err) => {
                eprintln!("Watched repo {id}: check failed: {err:?}");
                let message = err.to_string();
                if deps.watched_repos.get(&id).is_some_and(|watch| watch.error.as_ref() != Some(&message)) {
                    deps.watched_repos.update(&id, |watch| watch.error = Some(message));
                }
            }
        }
    }
}
