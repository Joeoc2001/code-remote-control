use crate::forge::{RepoReviewRequest, RepoSource, RepoWorkItem};
use crate::metadata::PendingTask;

pub const CREATED_ISSUE_URL_PATH: &str = "/run/crc-created-issue-url";
pub const IS_MATERIAL_PATH: &str = "/run/crc-is-material";

pub const ISSUE_PROMPT_SUFFIX: &str = "Ensure your implementation is thoroughly tested and is clearly correct from the test output. If you struggle to complete this in its entirety for any reason, including the task being too large, comment your findings and then stop.";

const GITHUB_BODY_GUIDANCE: &str = "When you post a pull request description or a comment, never pass `@-`, `@` or `-` as the body value: gh reads a body from stdin only via `--body-file -` or a raw `gh api -F body=@-`, so `--body @-` posts those two characters literally and the body you wrote is lost. Write the body to a temporary file and pass it with `gh pr create --body-file body.md`, `gh pr comment --body-file body.md`, or `gh api ... -F body=@body.md`. Never leave a description or comment body empty, and re-read what you posted to confirm the body arrived intact.";

const GITLAB_BODY_GUIDANCE: &str = "When you post a merge request description or a comment, never pass `@-`, `@` or `-` as the body value: the glab porcelain commands (`glab mr create --description`, `glab mr update --description`, `glab mr note -m`) do not read the body from stdin — only raw API calls such as `glab api -F 'description=@-'` do — so they post those characters literally and the body you wrote is lost. Write the body to a temporary file and pass it with `glab mr create --description \"$(cat body.md)\"`, `glab mr note -m \"$(cat body.md)\"`, or `glab api ... -F 'description=@body.md'`. Never leave a description or comment body empty, and re-read what you posted to confirm the body arrived intact.";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ReviewNitMode {
    Threads,
    Comment,
}

fn noun_of(source: RepoSource) -> &'static str {
    match source {
        RepoSource::Github => "pull request",
        RepoSource::Gitlab => "merge request",
    }
}

pub fn forge_body_guidance(source: RepoSource) -> &'static str {
    match source {
        RepoSource::Github => GITHUB_BODY_GUIDANCE,
        RepoSource::Gitlab => GITLAB_BODY_GUIDANCE,
    }
}

pub fn is_material_guidance(noun: &str) -> String {
    format!(
        "Before you finish, write `true` or `false` (and nothing else) to {IS_MATERIAL_PATH}: `true` if your pushed changes alter the behaviour or substance of the {noun} in a way a reviewer who already approved it would want to re-check; `false` if they are only a rebase onto main, conflict resolution that keeps the intended change, formatting, or a CI/nit fix that leaves the reviewed behaviour unchanged. If unsure, write `true`. The task is incomplete until that file holds `true` or `false`."
    )
}

pub fn build_issue_prompt(item: &RepoWorkItem) -> String {
    format!("Address issue {} at {}. {ISSUE_PROMPT_SUFFIX}", item.reference, item.url)
}

pub fn build_create_issue_prompt(text: &str, source: RepoSource) -> String {
    let (noun, body_command) = match source {
        RepoSource::Github => ("issue", "`gh issue create --body-file body.md`"),
        RepoSource::Gitlab => ("issue or work item", "`glab issue create --description \"$(cat body.md)\"`"),
    };
    format!(
        "Explore the codebase and open an {noun} with your findings and a plan for the request below. Do not implement the request — the deliverable is the open {noun}, containing what you learned from the codebase and a concrete implementation plan. Once it is open, write its URL (and nothing else) to {CREATED_ISSUE_URL_PATH}; the task is incomplete until that file holds the URL. Write the {noun} body to a temporary file and pass it with {body_command} — never pass `@-`, `@` or `-` as the body value, never leave the body empty, and re-read what you posted to confirm the body arrived intact.\n\nRequest:\n{text}"
    )
}

fn earlier_stages_guidance(item: &RepoWorkItem, merged_review_request_urls: &[String]) -> String {
    if merged_review_request_urls.is_empty() {
        return String::new();
    }
    let reference = &item.reference;
    let urls = merged_review_request_urls.join(", ");
    format!(
        " Earlier pull/merge requests for this issue ({urls}) have already been merged but did not close it; work out what remains, implement only that, and make sure the new pull/merge request closes the issue when merged (e.g. `Closes {reference}` in its description)."
    )
}

fn negated_closing_keyword_guidance(reference: &str) -> String {
    format!(
        "If it does not fully address the issue, keep closing keywords next to the issue reference out of the description and commit messages: they match even when negated, so \"does not close {reference}\" still closes the issue — write e.g. \"Part of {reference}\" instead."
    )
}

pub fn build_task_implement_prompt(
    item: &RepoWorkItem,
    source: RepoSource,
    merged_review_request_urls: &[String],
) -> String {
    let RepoWorkItem { reference, url, .. } = item;
    let earlier_stages = earlier_stages_guidance(item, merged_review_request_urls);
    let negated_keyword = negated_closing_keyword_guidance(reference);
    let is_material = is_material_guidance(noun_of(source));
    let body = forge_body_guidance(source);
    format!(
        "Address issue {reference} at {url}.{earlier_stages} Commit your work to a new branch, push it, and open a pull/merge request for it — the deliverable is an open pull/merge request, and the task is incomplete without one. If it fully addresses the issue, make it close the issue when merged (e.g. `Closes {reference}` in its description). {negated_keyword} {ISSUE_PROMPT_SUFFIX} {is_material} {body}"
    )
}

pub fn build_closure_notice_prompt(
    source: RepoSource,
    review_request_id: &str,
    review_request_url: &str,
    work_item_reference: &str,
    closes_work_item: bool,
) -> String {
    let (forge_name, sigil) = match source {
        RepoSource::Github => ("GitHub", "#"),
        RepoSource::Gitlab => ("GitLab", "!"),
    };
    let noun = noun_of(source);
    let subject = format!("According to {forge_name}, {noun} {sigil}{review_request_id} at {review_request_url}");
    let verdict = if closes_work_item {
        format!(
            "{subject} is currently set to close {work_item_reference} when merged. If the {noun} fully addresses the issue, no action is needed. If it does not, reword its description (and any commit message) so the issue stays open: closing keywords match even when negated, so \"does not close {work_item_reference}\" still closes it — write e.g. \"Part of {work_item_reference}\" instead. Re-read the description after editing."
        )
    } else {
        format!(
            "{subject} will not close {work_item_reference} when merged. If work remains on the issue, no action is needed. If the {noun} fully addresses it, add `Closes {work_item_reference}` on its own line in the description."
        )
    };
    format!("{verdict} {}", forge_body_guidance(source))
}

fn review_nit_guidance(noun: &str, nits: ReviewNitMode) -> String {
    match nits {
        ReviewNitMode::Threads => format!(
            "Open a resolvable discussion thread for each change that must be made before merge, and also for each nit or minor suggestion, so the follow-up agent addresses them before merge. Every unresolved thread blocks the merge automation and spawns a follow-up agent, so only raise nits you actually want fixed and leave out optional \"consider maybe\" remarks. If you have nothing to raise and the {noun} is acceptable to merge as-is, post your verdict as a single plain comment: not a resolvable thread, and not a review that requires resolution."
        ),
        ReviewNitMode::Comment => format!(
            "Only open resolvable discussion threads for changes that genuinely must be made before merge — every unresolved thread blocks the merge automation and spawns a follow-up agent. If changes are required, open threads for the must-fix items only and put any minor non-blocking suggestions in a plain comment alongside them. If the {noun} is acceptable to merge as-is, post your verdict together with any minor non-blocking suggestions as a single plain comment: not a resolvable thread, and not a review that requires resolution."
        ),
    }
}

pub fn build_review_request_prompt(item: &RepoReviewRequest, nits: ReviewNitMode) -> String {
    let noun = item.kind.noun();
    format!(
        "Review {noun} {} at {}. {} {}",
        item.reference,
        item.url,
        review_nit_guidance(noun, nits),
        forge_body_guidance(item.kind.source())
    )
}

fn material_and_body_guidance(item: &RepoReviewRequest) -> String {
    format!("{} {}", is_material_guidance(item.kind.noun()), forge_body_guidance(item.kind.source()))
}

pub fn build_review_comments_prompt(item: &RepoReviewRequest) -> String {
    format!(
        "Address all open comments on {} {} at {}, closing comments as they are resolved. {}",
        item.kind.noun(),
        item.reference,
        item.url,
        material_and_body_guidance(item)
    )
}

pub fn build_rebase_prompt(item: &RepoReviewRequest) -> String {
    let RepoReviewRequest { reference, url, target_branch: target, .. } = item;
    let noun = item.kind.noun();
    let guidance = material_and_body_guidance(item);
    format!(
        "Rebase {noun} {reference} at {url} onto its target branch `{target}`, resolving any merge conflicts, and force-push the rebased branch. Do not change the {noun}'s target branch. Then, if previous review left any nits or minor non-blocking suggestions on the {noun}, address them too in separate commits on top of the rebase and push those as well; if no such suggestions were given, or a suggestion is contentious or would expand the scope of the change, leave it alone rather than guessing. {guidance}"
    )
}

pub fn build_restack_prompt(item: &RepoReviewRequest, exclude_branches: &[String]) -> String {
    let RepoReviewRequest { reference, url, target_branch: target, .. } = item;
    let noun = item.kind.noun();
    let capitalised = format!("{}{}", noun[..1].to_uppercase(), &noun[1..]);
    let excluded = exclude_branches.iter().map(|branch| format!("`{branch}`")).collect::<Vec<_>>().join(", ");
    let guidance = material_and_body_guidance(item);
    format!(
        "{capitalised} {reference} at {url} has been restacked: its branch must now sit directly on top of its target branch `{target}` and contain only its own changes. The branch still carries commits from other {noun}s it used to be stacked on (their branches: {excluded}) which are no longer beneath it, or which have since landed in `{target}` in a different form. Rebase it onto `origin/{target}` (e.g. with `git rebase --onto`), dropping every commit that belongs to those branches rather than to this {noun}, resolve any conflicts, and force-push. Do not change the {noun}'s target branch. Afterwards confirm that the {noun}'s diff against `{target}` shows only its own changes. {guidance}"
    )
}

pub fn build_fix_ci_prompt(item: &RepoReviewRequest) -> String {
    format!(
        "Investigate the failing CI on {} {} at {} and push fixes to its branch until CI passes. {}",
        item.kind.noun(),
        item.reference,
        item.url,
        material_and_body_guidance(item)
    )
}

fn single_line(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

pub fn build_stall_poke_prompt(pending_tasks: Option<&[PendingTask]>, idle_minutes: i64) -> String {
    if let Some(pending) = pending_tasks.filter(|pending| !pending.is_empty()) {
        let listed = pending
            .iter()
            .map(|task| format!("{} \"{}\"", task.kind.into_str(), single_line(&task.label)))
            .collect::<Vec<_>>()
            .join(", ");
        return format!(
            "This session has been waiting on background work for over {idle_minutes} minutes without making progress: {listed}. Check whether each one is still making progress by reading its output file or agent status. Stop any that are hung, then either carry on with the task or finish it."
        );
    }
    format!(
        "No activity has been recorded in this session for over {idle_minutes} minutes. If the command you are running is hung, interrupt it and retry it in the background or with a timeout; otherwise carry on with the task, and finish it if it is complete."
    )
}
