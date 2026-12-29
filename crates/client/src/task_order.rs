use std::collections::HashMap;

use crc_protocol::{RepoRef, RepoSource, Task, TaskPhase, release_candidate_stack, release_slice};

use crate::collation::locale_compare;

fn priority(phase: TaskPhase) -> u8 {
    match phase {
        TaskPhase::Failed => 0,
        TaskPhase::WaitingApproval => 1,
        TaskPhase::Spawning
        | TaskPhase::AgentRunning
        | TaskPhase::WaitingCi
        | TaskPhase::Rebasing
        | TaskPhase::WaitingRelease
        | TaskPhase::Merging
        | TaskPhase::CheckingClosure
        | TaskPhase::Merged
        | TaskPhase::Paused => 2,
    }
}

pub fn sort_tasks<'a>(tasks: impl IntoIterator<Item = &'a Task>) -> Vec<&'a Task> {
    let mut sorted: Vec<&Task> = tasks.into_iter().collect();
    sorted.sort_by(|a, b| {
        priority(a.phase).cmp(&priority(b.phase)).then_with(|| locale_compare(&b.created_at, &a.created_at))
    });
    sorted
}

pub fn repo_key(source: RepoSource, full_name: &str) -> String {
    format!("{source}:{full_name}")
}

pub fn ref_key(repo: &RepoRef) -> String {
    repo_key(repo.repo_source, &repo.repo_full_name)
}

pub fn task_repos(tasks: &[Task]) -> Vec<RepoRef> {
    let repos: HashMap<String, RepoRef> = tasks.iter().map(Task::repo).map(|repo| (ref_key(&repo), repo)).collect();
    let mut sorted: Vec<(String, RepoRef)> = repos.into_iter().collect();
    sorted.sort_by(|(a, _), (b, _)| locale_compare(a, b));
    sorted.into_iter().map(|(_, repo)| repo).collect()
}

pub fn release_positions(tasks: &[Task]) -> HashMap<String, usize> {
    task_repos(tasks)
        .iter()
        .flat_map(|repo| {
            release_candidate_stack(tasks, repo)
                .into_iter()
                .enumerate()
                .map(|(index, task)| (task.id.clone(), index + 1))
        })
        .collect()
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct ArrangedTasks {
    pub release_candidates: Vec<Task>,
    pub slice_size: usize,
    pub others: Vec<Task>,
}

pub fn arrange_tasks(tasks: &[Task], repo: Option<&RepoRef>) -> ArrangedTasks {
    let cloned = |tasks: Vec<&Task>| tasks.into_iter().cloned().collect();
    let Some(repo) = repo else {
        return ArrangedTasks { others: cloned(sort_tasks(tasks)), ..ArrangedTasks::default() };
    };
    let stack = release_candidate_stack(tasks, repo);
    ArrangedTasks {
        slice_size: release_slice(&stack).len(),
        release_candidates: cloned(stack),
        others: cloned(sort_tasks(tasks.iter().filter(|task| task.is_in(repo) && task.release_candidate.is_none()))),
    }
}

#[cfg(test)]
#[path = "task_order_tests.rs"]
mod tests;
