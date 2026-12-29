use super::*;
use crate::fixtures::{awaiting, candidate, make_task};

const CREATED_AT: &str = "2026-01-01T00:00:00.000Z";

fn ids<'a>(tasks: impl IntoIterator<Item = &'a Task>) -> Vec<&'a str> {
    tasks.into_iter().map(|task| task.id.as_str()).collect()
}

fn in_repo(task: Task, full_name: &str) -> Task {
    Task { repo_full_name: full_name.to_owned(), ..task }
}

fn tasks() -> Vec<Task> {
    vec![
        candidate("3", "2026-02-03T00:00:00.000Z"),
        make_task("4", TaskPhase::AgentRunning, "2026-01-04T00:00:00.000Z"),
        awaiting(candidate("1", "2026-02-01T00:00:00.000Z")),
        make_task("5", TaskPhase::Failed, "2026-01-05T00:00:00.000Z"),
        candidate("2", "2026-02-02T00:00:00.000Z"),
        in_repo(make_task("6", TaskPhase::WaitingCi, "2026-01-06T00:00:00.000Z"), "example/other"),
        in_repo(candidate("7", "2026-02-01T12:00:00.000Z"), "example/other"),
        in_repo(make_task("8", TaskPhase::WaitingCi, "2026-01-08T00:00:00.000Z"), "example/third"),
        in_repo(candidate("9", "2026-02-01T12:00:00.000Z"), "example/fourth"),
    ]
}

#[test]
fn puts_failed_tasks_first_then_tasks_waiting_for_approval_then_everything_else() {
    let tasks = [
        TaskPhase::Spawning,
        TaskPhase::AgentRunning,
        TaskPhase::WaitingCi,
        TaskPhase::WaitingApproval,
        TaskPhase::Merging,
        TaskPhase::Merged,
        TaskPhase::Failed,
        TaskPhase::Paused,
    ]
    .map(|phase| make_task(phase.into_str(), phase, CREATED_AT));
    assert_eq!(
        ids(sort_tasks(&tasks)),
        ["failed", "waiting_approval", "spawning", "agent_running", "waiting_ci", "merging", "merged", "paused"]
    );
}

#[test]
fn orders_tasks_within_each_group_newest_first() {
    let tasks = [
        make_task("old-running", TaskPhase::AgentRunning, "2026-01-01T00:00:00.000Z"),
        make_task("new-merged", TaskPhase::Merged, "2026-01-03T00:00:00.000Z"),
        make_task("old-failed", TaskPhase::Failed, "2026-01-01T00:00:00.000Z"),
        make_task("new-approval", TaskPhase::WaitingApproval, "2026-01-03T00:00:00.000Z"),
        make_task("new-failed", TaskPhase::Failed, "2026-01-03T00:00:00.000Z"),
        make_task("old-approval", TaskPhase::WaitingApproval, "2026-01-01T00:00:00.000Z"),
        make_task("mid-paused", TaskPhase::Paused, "2026-01-02T00:00:00.000Z"),
    ];
    assert_eq!(
        ids(sort_tasks(&tasks)),
        ["new-failed", "old-failed", "new-approval", "old-approval", "new-merged", "mid-paused", "old-running"]
    );
}

#[test]
fn ignores_updated_at_so_cards_do_not_move_when_an_update_lands() {
    let mut older = make_task("older", TaskPhase::AgentRunning, "2026-01-01T00:00:00.000Z");
    let newer = make_task("newer", TaskPhase::AgentRunning, "2026-01-02T00:00:00.000Z");
    older.updated_at = "2026-02-01T00:00:00.000Z".to_owned();
    assert_eq!(ids(sort_tasks(&[older, newer])), ["newer", "older"]);
}

#[test]
fn lists_each_repository_once() {
    let names: Vec<String> = task_repos(&tasks()).into_iter().map(|repo| repo.repo_full_name).collect();
    assert_eq!(names, ["example/fourth", "example/other", "example/repo", "example/third"]);
}

#[test]
fn shows_every_task_in_the_usual_order_when_no_repository_is_selected() {
    let arranged = arrange_tasks(&tasks(), None);
    assert!(arranged.release_candidates.is_empty());
    assert_eq!(ids(&arranged.others), ["5", "1", "8", "6", "4", "3", "2", "7", "9"]);
}

#[test]
fn puts_the_selected_repositorys_stack_first_in_the_order_the_tasks_depend_on_each_other() {
    let repo = RepoRef { repo_source: RepoSource::Github, repo_full_name: "example/repo".to_owned() };
    let arranged = arrange_tasks(&tasks(), Some(&repo));
    assert_eq!(ids(&arranged.release_candidates), ["1", "2", "3"]);
    assert_eq!(ids(&arranged.others), ["5", "4"]);
    assert_eq!(arranged.slice_size, 0);
}

#[test]
fn numbers_release_candidates_per_repository() {
    let expected = [("1", 1), ("2", 2), ("3", 3), ("7", 1), ("9", 1)].map(|(id, position)| (id.to_owned(), position));
    assert_eq!(release_positions(&tasks()), HashMap::from(expected));
}
