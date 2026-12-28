import type { ContainerCodeStatus, ReviewRequestStatus } from "@crc/container-metadata-types";
import type { Task } from "../types.js";
import type { QuickPromptPatch } from "./quick-prompt-store.js";
import type { SchedulerDeps } from "./scheduler.js";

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

export function updateQuickPrompt(deps: SchedulerDeps, id: string, patch: QuickPromptPatch): void {
  const updated = deps.quickPrompts.update(id, patch);
  if (updated) deps.broadcastQuickPromptUpdated(updated);
}

function recordQuickPromptReviewRequest(
  deps: SchedulerDeps,
  task: Task,
  reviewRequestId: string,
  replacedId: string | null,
): void {
  if (task.quickPromptId === null) return;
  const prompt = deps.quickPrompts.get(task.quickPromptId);
  if (!prompt) return;
  const others = prompt.reviewRequestIds.filter((id) => id !== replacedId);
  if (others.includes(reviewRequestId)) return;
  updateQuickPrompt(deps, prompt.id, { reviewRequestIds: [...others, reviewRequestId] });
}

function linkReviewRequest(deps: SchedulerDeps, task: Task, { id, url, sourceBranch }: ReviewRequestStatus): void {
  const replacedId = task.reviewRequest?.id ?? null;
  task.reviewRequest = { id, url, sourceBranch };
  if (replacedId !== null) task.approval = null;
  recordQuickPromptReviewRequest(deps, task, id, replacedId);
}

export function captureFinishedAttemptLink(
  deps: SchedulerDeps,
  task: Task,
  attempt: Pick<Task["attempts"][number], "step">,
  codeStatus: ContainerCodeStatus,
): void {
  const found = codeStatus.reviewRequest;
  if (!found || found.id === task.reviewRequest?.id) return;
  if (task.reviewRequest && attempt.step !== "implement") return;
  linkReviewRequest(deps, task, found);
}

export function captureProvisionalLink(deps: SchedulerDeps, task: Task, codeStatus: ContainerCodeStatus): boolean {
  const found = codeStatus.reviewRequest;
  if (task.reviewRequest || !found || !found.state.toLowerCase().startsWith("open")) return false;
  const alreadyReferenced = deps.store
    .list()
    .some((other) => isSameRepo(other, task) && referencesReviewRequest(other, found.id));
  if (alreadyReferenced) return false;
  linkReviewRequest(deps, task, found);
  return true;
}
