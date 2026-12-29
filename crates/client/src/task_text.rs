use crc_protocol::{RepoSource, Task, TaskPhase, TaskStep, WorkItemKind};

const TITLE_LENGTH: usize = 100;

pub fn step_label(step: TaskStep) -> &'static str {
    match step {
        TaskStep::CreateIssue => "Create issue",
        TaskStep::Implement => "Implement",
        TaskStep::FixCi => "Fix CI",
        TaskStep::Rebase => "Rebase",
        TaskStep::Review => "Review",
        TaskStep::AddressComments => "Address comments",
    }
}

pub fn first_line(text: &str) -> &str {
    text.split('\n').next().unwrap_or_default()
}

pub fn truncated(text: &str, length: usize) -> String {
    match text.char_indices().nth(length) {
        Some((end, _)) => format!("{}…", &text[..end]),
        None => text.to_owned(),
    }
}

pub fn task_title(task: &Task) -> String {
    if let Some(item) = &task.work_item {
        return format!("{} {}", item.reference, item.title);
    }
    if let (None, Some(review_request)) = (&task.source_text, &task.review_request) {
        let prefix = match task.repo_source {
            RepoSource::Gitlab => "MR !",
            RepoSource::Github => "PR #",
        };
        return format!("{prefix}{} {}", review_request.id, review_request.source_branch);
    }
    truncated(first_line(task.source_text.as_deref().unwrap_or_default()).trim(), TITLE_LENGTH)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WorkItemState {
    Open,
    Closed,
}

impl WorkItemState {
    pub fn as_str(self) -> &'static str {
        match self {
            WorkItemState::Open => "open",
            WorkItemState::Closed => "closed",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WorkItemLink {
    pub url: String,
    pub label: String,
    pub state: WorkItemState,
}

pub fn task_work_item(task: &Task) -> Option<WorkItemLink> {
    let Some(item) = &task.work_item else {
        let url = task.created_issue_url.clone()?;
        return Some(WorkItemLink { url, label: "Issue".to_owned(), state: WorkItemState::Open });
    };
    let kind = match item.kind {
        WorkItemKind::Issue => "Issue",
        WorkItemKind::WorkItem => "Work item",
    };
    Some(WorkItemLink {
        url: item.url.clone(),
        label: format!("{kind} {}", item.reference),
        state: if task.phase == TaskPhase::Merged { WorkItemState::Closed } else { WorkItemState::Open },
    })
}

pub fn review_request_state(phase: TaskPhase) -> &'static str {
    if matches!(phase, TaskPhase::Merged | TaskPhase::CheckingClosure) { "merged" } else { "open" }
}

#[cfg(test)]
mod tests {
    use crc_protocol::TaskReviewRequestRef;

    use super::*;
    use crate::fixtures::make_task;

    const CREATED_AT: &str = "2026-01-01T00:00:00.000Z";

    fn text_task(created_issue_url: Option<&str>) -> Task {
        Task {
            work_item: None,
            source_text: Some("Text task".to_owned()),
            created_issue_url: created_issue_url.map(str::to_owned),
            ..make_task("t", TaskPhase::AgentRunning, CREATED_AT)
        }
    }

    #[test]
    fn labels_an_issue_by_its_reference_and_links_to_it() {
        assert_eq!(
            task_work_item(&make_task("12", TaskPhase::AgentRunning, CREATED_AT)),
            Some(WorkItemLink {
                url: "https://example.test/issues/12".to_owned(),
                label: "Issue #12".to_owned(),
                state: WorkItemState::Open,
            })
        );
    }

    #[test]
    fn labels_a_gitlab_work_item_as_a_work_item() {
        let mut task = make_task("7", TaskPhase::WaitingCi, CREATED_AT);
        task.work_item.as_mut().unwrap().kind = WorkItemKind::WorkItem;
        assert_eq!(task_work_item(&task).unwrap().label, "Work item #7");
    }

    #[test]
    fn is_closed_only_once_the_task_is_merged() {
        for phase in [
            TaskPhase::Spawning,
            TaskPhase::AgentRunning,
            TaskPhase::WaitingCi,
            TaskPhase::WaitingApproval,
            TaskPhase::Merging,
            TaskPhase::CheckingClosure,
            TaskPhase::Merged,
            TaskPhase::Failed,
            TaskPhase::Paused,
        ] {
            let closed = task_work_item(&make_task("1", phase, CREATED_AT)).unwrap().state == WorkItemState::Closed;
            assert_eq!(closed, phase == TaskPhase::Merged, "{phase}");
        }
    }

    #[test]
    fn falls_back_to_the_created_issue_url_before_the_issue_is_adopted() {
        assert_eq!(
            task_work_item(&text_task(Some("https://example.test/issues/99"))),
            Some(WorkItemLink {
                url: "https://example.test/issues/99".to_owned(),
                label: "Issue".to_owned(),
                state: WorkItemState::Open,
            })
        );
    }

    #[test]
    fn prefers_the_adopted_work_item_over_the_created_issue_url() {
        let mut task = make_task("5", TaskPhase::AgentRunning, CREATED_AT);
        task.created_issue_url = Some("https://example.test/issues/other".to_owned());
        assert_eq!(task_work_item(&task).unwrap().url, "https://example.test/issues/5");
    }

    #[test]
    fn is_absent_for_a_text_task_with_no_issue_yet() {
        assert_eq!(task_work_item(&text_task(None)), None);
    }

    #[test]
    fn names_the_review_request_and_its_source_branch() {
        let mut task = Task {
            source_text: None,
            review_request: Some(TaskReviewRequestRef {
                id: "12".to_owned(),
                url: "https://example.test/pull/12".to_owned(),
                source_branch: "feature".to_owned(),
            }),
            ..text_task(None)
        };
        assert_eq!(task_title(&task), "PR #12 feature");
        task.repo_source = RepoSource::Gitlab;
        assert_eq!(task_title(&task), "MR !12 feature");
    }

    #[test]
    fn titles_a_text_task_with_its_shortened_first_line() {
        let titled = |text: &str| task_title(&Task { source_text: Some(text.to_owned()), ..text_task(None) });
        assert_eq!(titled(" First \nSecond"), "First");
        assert_eq!(titled(&"é".repeat(100)), "é".repeat(100));
        assert_eq!(titled(&"é".repeat(101)), format!("{}…", "é".repeat(100)));
    }
}
