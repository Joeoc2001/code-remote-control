import { releaseCandidateStack } from "../types.js";
import type { Task } from "../types.js";

function sourceBranch(task: Task): string {
  if (!task.reviewRequest) {
    throw new Error(`Release candidate ${task.id} has no linked PR/MR`);
  }
  return task.reviewRequest.sourceBranch;
}

export function enterReleaseCandidates(task: Task, now: Date): void {
  if (task.releaseCandidate !== null) return;
  sourceBranch(task);
  task.releaseCandidate = { enteredAt: now.toISOString(), state: "pending", verified: null, landing: null, releasing: null };
}

export function requireRestack(task: Task, excludeBranches: string[], now: Date, agentRequired = true): void {
  if (excludeBranches.length === 0) return;
  task.restack = {
    excludeBranches: [...new Set([...(task.restack?.excludeBranches ?? []), ...excludeBranches])],
    requestedAt: now.toISOString(),
    agentRequired: agentRequired || (task.restack?.agentRequired ?? false),
  };
}

export function restackNeedsAgent(task: Task): boolean {
  return task.restack?.agentRequired ?? false;
}

export function leaveReleaseCandidates(allTasks: Task[], task: Task, now: Date): Task[] {
  if (task.releaseCandidate === null) {
    throw new Error(`Task ${task.id} is not a release candidate`);
  }
  const stack = releaseCandidateStack(allTasks, task);
  const index = stack.findIndex((candidate) => candidate.id === task.id);
  if (index === -1) {
    throw new Error(`Release candidate ${task.id} is missing from its repository's stack`);
  }
  const below = stack.slice(0, index);
  const above = stack.slice(index + 1);

  for (const dependant of above) {
    requireRestack(dependant, [sourceBranch(task)], now);
    dependant.releaseCandidate!.state = "pending";
    dependant.releaseCandidate!.verified = null;
    dependant.releaseCandidate!.landing = null;
    dependant.releaseCandidate!.releasing = null;
  }
  task.releaseCandidate = null;
  requireRestack(task, below.map(sourceBranch), now);
  return above;
}

export function startRelease(slice: Task[], now: Date): void {
  if (slice.length === 0) {
    throw new Error("Cannot start a release of no release candidates");
  }
  for (const member of slice) {
    if (member.releaseCandidate === null) {
      throw new Error(`Task ${member.id} is not a release candidate`);
    }
    member.releaseCandidate.releasing = { startedAt: now.toISOString() };
  }
}
