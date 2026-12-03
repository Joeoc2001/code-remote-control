import type { ReviewRequestApproval } from "../forge/index.js";
import type { RepoSource, Task, TaskPhase } from "../types.js";
import { approvalCoversHead } from "./approval.js";
import { approvedSinceLastCancellation, forkCannotStackReason } from "./decide.js";
import { enterReleaseCandidates } from "./release-candidates.js";
import type { SchedulerDeps } from "./scheduler.js";

export const APPROVAL_POLL_INTERVAL_MS = 30_000;

export type ApprovalPollDeps = Pick<SchedulerDeps, "store" | "getForge" | "broadcastTaskUpdated" | "now">;

const IDLE_PHASES: readonly TaskPhase[] = ["waiting_ci", "rebasing", "waiting_approval", "waiting_release"];

interface Sighting {
  taskId: string;
  approval: ReviewRequestApproval;
  diffHash: string | null;
}

function isPolled(task: Task): boolean {
  return task.reviewRequest !== null && task.phase !== "merged" && task.phase !== "checking_closure";
}

function isUnrecorded(task: Task, approval: ReviewRequestApproval): boolean {
  return (
    isPolled(task) &&
    task.reviewRequest!.id === approval.id &&
    approvedSinceLastCancellation(task, approval.humanApprovedAt) &&
    !approvalCoversHead(task.approval, approval.headSha)
  );
}

function isForkOutsideStack(task: Task, approval: ReviewRequestApproval): boolean {
  return task.releaseCandidate === null && approval.fromFork;
}

function recordSighting(deps: ApprovalPollDeps, { taskId, approval, diffHash }: Sighting): void {
  const task = deps.store.get(taskId);
  if (!task || !isUnrecorded(task, approval)) return;
  if (isForkOutsideStack(task, approval)) {
    if (task.activeContainerId !== null || !IDLE_PHASES.includes(task.phase)) return;
    task.phase = "failed";
    task.error = forkCannotStackReason(approval.reference);
  } else {
    const now = deps.now();
    task.approval = {
      approvedAt: task.approval?.approvedAt ?? now.toISOString(),
      headSha: approval.headSha,
      diffHash,
      carriesTo: null,
      rebasingFrom: null,
    };
    enterReleaseCandidates(task, now);
  }
  deps.store.save(task);
  deps.broadcastTaskUpdated(task);
}

async function pollRepository(deps: ApprovalPollDeps, repoSource: RepoSource, repoFullName: string): Promise<void> {
  const forge = deps.getForge(repoSource);
  const inRepo = () =>
    deps.store.list().filter((task) => task.repoSource === repoSource && task.repoFullName === repoFullName);
  const ids = inRepo()
    .filter(isPolled)
    .map((task) => task.reviewRequest!.id);
  if (ids.length === 0) return;

  const approvals = await forge.listApprovals(repoFullName, ids);
  const sightings: Sighting[] = [];
  for (const approval of approvals) {
    for (const task of inRepo().filter((candidate) => isUnrecorded(candidate, approval))) {
      const diffHash = isForkOutsideStack(task, approval) ? null : await forge.getDiffHash(repoFullName, approval.id);
      sightings.push({ taskId: task.id, approval, diffHash });
    }
  }

  for (const sighting of sightings) recordSighting(deps, sighting);
}

export async function runApprovalPoll(deps: ApprovalPollDeps): Promise<void> {
  const repos = new Map<string, { repoSource: RepoSource; repoFullName: string }>();
  for (const { repoSource, repoFullName } of deps.store.list().filter(isPolled)) {
    repos.set(`${repoSource}:${repoFullName}`, { repoSource, repoFullName });
  }

  const failures: unknown[] = [];
  for (const { repoSource, repoFullName } of repos.values()) {
    try {
      await pollRepository(deps, repoSource, repoFullName);
    } catch (err) {
      console.error(`Approval poll of ${repoSource}:${repoFullName} failed:`, err);
      failures.push(err);
    }
  }
  if (failures.length > 0) {
    throw new AggregateError(failures, `Approval poll failed for ${failures.length} of ${repos.size} repositories`);
  }
}
