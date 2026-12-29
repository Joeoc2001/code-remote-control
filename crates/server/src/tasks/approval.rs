use crc_protocol::TaskApproval;

use crate::tasks::Deps;

pub fn approval_covers_head(approval: Option<&TaskApproval>, head_sha: Option<&str>) -> bool {
    let (Some(approval), Some(head_sha)) = (approval, head_sha) else { return false };
    approval.head_sha == head_sha
        || approval.carries_to.as_deref() == Some(head_sha)
        || approval.rebasing_from.as_deref() == Some(head_sha)
}

pub async fn withdraw_approval(deps: &Deps, task_id: &str) -> anyhow::Result<()> {
    let Some(task) = deps.store.get(task_id) else { return Ok(()) };
    if let (Some(_), Some(review_request)) = (&task.approval, &task.review_request) {
        deps.forge_of(&task).unapprove(&task.repo_full_name, &review_request.id).await?;
    }
    let cancelled_at = deps.now_iso();
    deps.store.update(task_id, |task| {
        task.approval = None;
        task.approval_cancelled_at = Some(cancelled_at);
    });
    Ok(())
}
