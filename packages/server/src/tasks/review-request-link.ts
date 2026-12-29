import { isDeepStrictEqual } from "node:util";
import type { ContainerCodeStatus, ReviewRequestStatus } from "@crc/container-metadata-types";
import { mentionedWorkItems } from "../forge/mentions.js";
import type { RepoReviewRequest, Task, TaskAttempt } from "../types.js";
import type { QuickPromptPatch } from "./quick-prompt-store.js";
import { leaveReleaseCandidates } from "./release-candidates.js";
import type { SchedulerDeps } from "./scheduler.js";

export type LinkDeps = Pick<
  SchedulerDeps,
  "store" | "quickPrompts" | "getForge" | "broadcastTaskUpdated" | "broadcastQuickPromptUpdated" | "now"
>;

export function isSameRepo(
  a: Pick<Task, "repoSource" | "repoFullName">,
  b: Pick<Task, "repoSource" | "repoFullName">,
): boolean {
  return a.repoSource === b.repoSource && a.repoFullName === b.repoFullName;
}

export function referencesReviewRequest(task: Task, reviewRequestId: string): boolean {
  return (
    task.reviewRequest?.id === reviewRequestId ||
    task.completedStages.some((stage) => stage.reviewRequest.id === reviewRequestId)
  );
}

export function mentionsWorkItemOf(reviewRequest: RepoReviewRequest, task: Task): boolean {
  return task.workItem !== null && mentionedWorkItems(reviewRequest, [task.workItem]).length > 0;
}

export function updateQuickPrompt(deps: LinkDeps, id: string, patch: QuickPromptPatch): void {
  const updated = deps.quickPrompts.update(id, patch);
  if (updated) deps.broadcastQuickPromptUpdated(updated);
}

function patchQuickPromptReviewRequests(deps: LinkDeps, task: Task, patch: (ids: string[]) => string[]): void {
  if (task.quickPromptId === null) return;
  const prompt = deps.quickPrompts.get(task.quickPromptId);
  if (!prompt) return;
  const reviewRequestIds = patch(prompt.reviewRequestIds);
  if (isDeepStrictEqual(reviewRequestIds, prompt.reviewRequestIds)) return;
  updateQuickPrompt(deps, prompt.id, { reviewRequestIds });
}

export function unlinkReviewRequest(deps: LinkDeps, task: Task): void {
  if (!task.reviewRequest) return;
  const unlinkedId = task.reviewRequest.id;
  if (task.releaseCandidate !== null) {
    for (const dependant of leaveReleaseCandidates(deps.store.list(), task, deps.now())) {
      deps.store.save(dependant);
      deps.broadcastTaskUpdated(dependant);
    }
  }
  task.restack = null;
  task.approval = null;
  task.reviewRequest = null;
  patchQuickPromptReviewRequests(deps, task, (ids) => ids.filter((id) => id !== unlinkedId));
}

function linkReviewRequest(deps: LinkDeps, task: Task, { id, url, sourceBranch }: ReviewRequestStatus): void {
  unlinkReviewRequest(deps, task);
  task.reviewRequest = { id, url, sourceBranch };
  patchQuickPromptReviewRequests(deps, task, (ids) => (ids.includes(id) ? ids : [...ids, id]));
}

type LinkingAttempt = Pick<TaskAttempt, "step" | "closureNotice">;

function hasUnconfirmedLink(task: Task, attempt: LinkingAttempt): boolean {
  return attempt.step === "implement" && attempt.closureNotice === null && task.reviewRequest !== null;
}

export function captureFinishedAttemptLink(
  deps: LinkDeps,
  task: Task,
  attempt: LinkingAttempt,
  codeStatus: ContainerCodeStatus,
): void {
  const found = codeStatus.reviewRequest;
  if (!found) {
    if (hasUnconfirmedLink(task, attempt)) unlinkReviewRequest(deps, task);
    return;
  }
  if (found.id === task.reviewRequest?.id) return;
  if (task.reviewRequest && attempt.step !== "implement") return;
  linkReviewRequest(deps, task, found);
  attempt.closureNotice = null;
}

export async function hasUncorroboratedLink(
  deps: LinkDeps,
  task: Task,
  attempt: LinkingAttempt,
): Promise<boolean> {
  if (!task.reviewRequest || !hasUnconfirmedLink(task, attempt)) return false;
  const reviewRequest = await deps
    .getForge(task.repoSource)
    .getReviewRequest(task.repoFullName, task.reviewRequest.id);
  return !mentionsWorkItemOf(reviewRequest, task);
}

export async function dropUncorroboratedLink(
  deps: LinkDeps,
  task: Task,
  attempt: LinkingAttempt,
): Promise<void> {
  const uncorroborated = await hasUncorroboratedLink(deps, task, attempt);
  if (deps.store.get(task.id) !== task || !uncorroborated) return;
  unlinkReviewRequest(deps, task);
}

export function captureProvisionalLink(deps: LinkDeps, task: Task, codeStatus: ContainerCodeStatus): boolean {
  const found = codeStatus.reviewRequest;
  if (task.reviewRequest || !found || !found.state.toLowerCase().startsWith("open")) return false;
  const alreadyReferenced = deps.store
    .list()
    .some((other) => isSameRepo(other, task) && referencesReviewRequest(other, found.id));
  if (alreadyReferenced) return false;
  linkReviewRequest(deps, task, found);
  return true;
}
