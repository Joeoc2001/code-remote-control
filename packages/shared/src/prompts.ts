import type { RepoReviewRequest, RepoSource, RepoWorkItem } from "./types.js";

export const ISSUE_PROMPT_SUFFIX = "Ensure your implementation is thoroughly tested and is clearly correct from the test output. If you struggle to complete this in its entirety for any reason, including the task being too large, comment your findings and then stop.";

const GITHUB_BODY_GUIDANCE = "When you post a pull request description or a comment, never pass `@-`, `@` or `-` as the body value: gh reads a body from stdin only via `--body-file -` or a raw `gh api -F body=@-`, so `--body @-` posts those two characters literally and the body you wrote is lost. Write the body to a temporary file and pass it with `gh pr create --body-file body.md`, `gh pr comment --body-file body.md`, or `gh api ... -F body=@body.md`. Never leave a description or comment body empty, and re-read what you posted to confirm the body arrived intact.";

const GITLAB_BODY_GUIDANCE = "When you post a merge request description or a comment, never pass `@-`, `@` or `-` as the body value: the glab porcelain commands (`glab mr create --description`, `glab mr update --description`, `glab mr note -m`) do not read the body from stdin — only raw API calls such as `glab api -F \'description=@-\'` do — so they post those characters literally and the body you wrote is lost. Write the body to a temporary file and pass it with `glab mr create --description \"$(cat body.md)\"`, `glab mr note -m \"$(cat body.md)\"`, or `glab api ... -F \'description=@body.md\'`. Never leave a description or comment body empty, and re-read what you posted to confirm the body arrived intact.";

export function forgeBodyGuidance(source: RepoSource): string {
  return source === "gitlab" ? GITLAB_BODY_GUIDANCE : GITHUB_BODY_GUIDANCE;
}

function reviewRequestBodyGuidance(item: Pick<RepoReviewRequest, "kind">): string {
  return forgeBodyGuidance(item.kind === "merge_request" ? "gitlab" : "github");
}

export function reviewRequestNoun(item: Pick<RepoReviewRequest, "kind">): string {
  return item.kind === "merge_request" ? "merge request" : "pull request";
}

export function buildIssuePrompt(item: RepoWorkItem): string {
  return `Address issue ${item.reference} at ${item.url}. ${ISSUE_PROMPT_SUFFIX}`;
}

export const CREATED_ISSUE_URL_PATH = "/run/crc-created-issue-url";

export const IS_MATERIAL_PATH = "/run/crc-is-material";

export function isMaterialGuidance(noun: string): string {
  return `Before you finish, write \`true\` or \`false\` (and nothing else) to ${IS_MATERIAL_PATH}: \`true\` if your pushed changes alter the behaviour or substance of the ${noun} in a way a reviewer who already approved it would want to re-check; \`false\` if they are only a rebase onto main, conflict resolution that keeps the intended change, formatting, or a CI/nit fix that leaves the reviewed behaviour unchanged. If unsure, write \`true\`. The task is incomplete until that file holds \`true\` or \`false\`.`;
}

export function buildCreateIssuePrompt(text: string, source: RepoSource): string {
  const noun = source === "gitlab" ? "issue or work item" : "issue";
  const bodyCommand =
    source === "gitlab" ? '`glab issue create --description "$(cat body.md)"`' : "`gh issue create --body-file body.md`";
  return `Explore the codebase and open an ${noun} with your findings and a plan for the request below. Do not implement the request — the deliverable is the open ${noun}, containing what you learned from the codebase and a concrete implementation plan. Once it is open, write its URL (and nothing else) to ${CREATED_ISSUE_URL_PATH}; the task is incomplete until that file holds the URL. Write the ${noun} body to a temporary file and pass it with ${bodyCommand} — never pass \`@-\`, \`@\` or \`-\` as the body value, never leave the body empty, and re-read what you posted to confirm the body arrived intact.\n\nRequest:\n${text}`;
}

function earlierStagesGuidance(item: RepoWorkItem, mergedReviewRequestUrls: string[]): string {
  if (mergedReviewRequestUrls.length === 0) return "";
  return ` Earlier pull/merge requests for this issue (${mergedReviewRequestUrls.join(", ")}) have already been merged but did not close it; work out what remains, implement only that, and make sure the new pull/merge request closes the issue when merged (e.g. \`Closes ${item.reference}\` in its description).`;
}

function negatedClosingKeywordGuidance(item: Pick<RepoWorkItem, "reference">): string {
  return `If it does not fully address the issue, keep closing keywords next to the issue reference out of the description and commit messages: they match even when negated, so "does not close ${item.reference}" still closes the issue — write e.g. "Part of ${item.reference}" instead.`;
}

export function buildTaskImplementPrompt(
  item: RepoWorkItem,
  source: RepoSource,
  mergedReviewRequestUrls: string[] = [],
): string {
  return `Address issue ${item.reference} at ${item.url}.${earlierStagesGuidance(item, mergedReviewRequestUrls)} Commit your work to a new branch, push it, and open a pull/merge request for it — the deliverable is an open pull/merge request, and the task is incomplete without one. If it fully addresses the issue, make it close the issue when merged (e.g. \`Closes ${item.reference}\` in its description). ${negatedClosingKeywordGuidance(item)} ${ISSUE_PROMPT_SUFFIX} ${isMaterialGuidance(source === "gitlab" ? "merge request" : "pull request")} ${forgeBodyGuidance(source)}`;
}

export function buildClosureNoticePrompt(
  source: RepoSource,
  reviewRequest: { id: string; url: string },
  workItem: Pick<RepoWorkItem, "reference">,
  closesWorkItem: boolean,
): string {
  const gitlab = source === "gitlab";
  const forgeName = gitlab ? "GitLab" : "GitHub";
  const noun = gitlab ? "merge request" : "pull request";
  const reference = `${gitlab ? "!" : "#"}${reviewRequest.id}`;
  const verdict = closesWorkItem
    ? `According to ${forgeName}, ${noun} ${reference} at ${reviewRequest.url} is currently set to close ${workItem.reference} when merged. If the ${noun} fully addresses the issue, no action is needed. If it does not, reword its description (and any commit message) so the issue stays open: closing keywords match even when negated, so "does not close ${workItem.reference}" still closes it — write e.g. "Part of ${workItem.reference}" instead. Re-read the description after editing.`
    : `According to ${forgeName}, ${noun} ${reference} at ${reviewRequest.url} will not close ${workItem.reference} when merged. If work remains on the issue, no action is needed. If the ${noun} fully addresses it, add \`Closes ${workItem.reference}\` on its own line in the description.`;
  return `${verdict} ${forgeBodyGuidance(source)}`;
}

export type ReviewNitMode = "threads" | "comment";

function reviewNitGuidance(noun: string, nits: ReviewNitMode): string {
  if (nits === "threads") {
    return `Open a resolvable discussion thread for each change that must be made before merge, and also for each nit or minor suggestion, so the follow-up agent addresses them before merge. Every unresolved thread blocks the merge automation and spawns a follow-up agent, so only raise nits you actually want fixed and leave out optional "consider maybe" remarks. If you have nothing to raise and the ${noun} is acceptable to merge as-is, post your verdict as a single plain comment: not a resolvable thread, and not a review that requires resolution.`;
  }
  return `Only open resolvable discussion threads for changes that genuinely must be made before merge — every unresolved thread blocks the merge automation and spawns a follow-up agent. If changes are required, open threads for the must-fix items only and put any minor non-blocking suggestions in a plain comment alongside them. If the ${noun} is acceptable to merge as-is, post your verdict together with any minor non-blocking suggestions as a single plain comment: not a resolvable thread, and not a review that requires resolution.`;
}

export function buildReviewRequestPrompt(
  item: Pick<RepoReviewRequest, "kind" | "reference" | "url">,
  nits: ReviewNitMode,
): string {
  const noun = reviewRequestNoun(item);
  return `Review ${noun} ${item.reference} at ${item.url}. ${reviewNitGuidance(noun, nits)} ${reviewRequestBodyGuidance(item)}`;
}

export function buildReviewCommentsPrompt(item: Pick<RepoReviewRequest, "kind" | "reference" | "url">): string {
  return `Address all open comments on ${reviewRequestNoun(item)} ${item.reference} at ${item.url}, closing comments as they are resolved. ${isMaterialGuidance(reviewRequestNoun(item))} ${reviewRequestBodyGuidance(item)}`;
}

type RebaseTarget = Pick<RepoReviewRequest, "kind" | "reference" | "url" | "targetBranch">;

export function buildRebasePrompt(item: RebaseTarget): string {
  const noun = reviewRequestNoun(item);
  return `Rebase ${noun} ${item.reference} at ${item.url} onto its target branch \`${item.targetBranch}\`, resolving any merge conflicts, and force-push the rebased branch. Do not change the ${noun}'s target branch. Then, if previous review left any nits or minor non-blocking suggestions on the ${noun}, address them too in separate commits on top of the rebase and push those as well; if no such suggestions were given, or a suggestion is contentious or would expand the scope of the change, leave it alone rather than guessing. ${isMaterialGuidance(noun)} ${reviewRequestBodyGuidance(item)}`;
}

export function buildRestackPrompt(item: RebaseTarget, excludeBranches: string[]): string {
  const noun = reviewRequestNoun(item);
  const excluded = excludeBranches.map((branch) => `\`${branch}\``).join(", ");
  return `${noun.charAt(0).toUpperCase()}${noun.slice(1)} ${item.reference} at ${item.url} has been restacked: its branch must now sit directly on top of its target branch \`${item.targetBranch}\` and contain only its own changes. The branch still carries commits from other ${noun}s it used to be stacked on (their branches: ${excluded}) which are no longer beneath it, or which have since landed in \`${item.targetBranch}\` in a different form. Rebase it onto \`origin/${item.targetBranch}\` (e.g. with \`git rebase --onto\`), dropping every commit that belongs to those branches rather than to this ${noun}, resolve any conflicts, and force-push. Do not change the ${noun}'s target branch. Afterwards confirm that the ${noun}'s diff against \`${item.targetBranch}\` shows only its own changes. ${isMaterialGuidance(noun)} ${reviewRequestBodyGuidance(item)}`;
}

export function buildFixCiPrompt(item: Pick<RepoReviewRequest, "kind" | "reference" | "url">): string {
  return `Investigate the failing CI on ${reviewRequestNoun(item)} ${item.reference} at ${item.url} and push fixes to its branch until CI passes. ${isMaterialGuidance(reviewRequestNoun(item))} ${reviewRequestBodyGuidance(item)}`;
}

export interface StalledBackgroundTask {
  kind: "shell" | "monitor" | "agent" | "remote";
  label: string;
}

function singleLine(text: string): string {
  return text.replace(/\s+/g, " ").trim();
}

export function buildStallPokePrompt(pendingTasks: StalledBackgroundTask[] | null, idleMinutes: number): string {
  if (pendingTasks !== null && pendingTasks.length > 0) {
    const listed = pendingTasks.map((task) => `${task.kind} "${singleLine(task.label)}"`).join(", ");
    return `This session has been waiting on background work for over ${idleMinutes} minutes without making progress: ${listed}. Check whether each one is still making progress by reading its output file or agent status. Stop any that are hung, then either carry on with the task or finish it.`;
  }
  return `No activity has been recorded in this session for over ${idleMinutes} minutes. If the command you are running is hung, interrupt it and retry it in the background or with a timeout; otherwise carry on with the task, and finish it if it is complete.`;
}
