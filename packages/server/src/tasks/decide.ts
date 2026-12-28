import type { RepoReviewRequest, Task, TaskAttempt, TaskPhase, TaskStep } from "../types.js";
import { isStdinPlaceholderBody } from "../forge/body.js";
import { timestampMs } from "../forge/timestamp.js";
import { restackNeedsAgent } from "./release-candidates.js";

export const PER_STEP_SPAWN_CAP = 3;
export const TOTAL_SPAWN_CAP = 12;
export const REVIEW_CYCLE_CAP = 3;
export const NIT_THREAD_REVIEW_LIMIT = 2;
export const FORGE_REBASE_TIMEOUT_MS = 5 * 60 * 1000;

if (NIT_THREAD_REVIEW_LIMIT >= REVIEW_CYCLE_CAP) {
  throw new Error(
    `NIT_THREAD_REVIEW_LIMIT (${NIT_THREAD_REVIEW_LIMIT}) must be below REVIEW_CYCLE_CAP (${REVIEW_CYCLE_CAP})`,
  );
}

const PER_STEP_CAPPED_STEPS: readonly TaskStep[] = ["fix_ci", "rebase"];
const REVIEW_CYCLE_STEPS: readonly TaskStep[] = ["review", "address_comments"];
const APPROVAL_STAGE_PHASES: readonly TaskPhase[] = ["waiting_approval", "waiting_release"];

export interface StackContext {
  position: "standalone" | "bottom" | "stacked";
  desiredBase: string | null;
  parentSettled: boolean;
  releaseInProgress: boolean;
  mainTipSha(): Promise<string>;
  sameTree(shaA: string, shaB: string): Promise<boolean>;
  mergesBySquash(): Promise<boolean>;
  now(): Date;
}

export const STANDALONE_STACK: StackContext = {
  position: "standalone",
  desiredBase: null,
  parentSettled: true,
  releaseInProgress: false,
  mainTipSha: async () => {
    throw new Error("A standalone task has no release-candidate landing to check against the main branch");
  },
  sameTree: async () => {
    throw new Error("A standalone task has no release-candidate landing whose content could be compared");
  },
  mergesBySquash: async () => {
    throw new Error("A standalone task has no release-candidate landing to restack");
  },
  now: () => new Date(),
};

export type TaskDecision =
  | { kind: "noop"; phase: TaskPhase | null }
  | { kind: "spawn"; step: TaskStep; headShaBefore: string | null; diffHashBefore: string | null }
  | { kind: "mark_reviewed"; headSha: string; diffHash: string }
  | { kind: "forge_rebase"; headSha: string }
  | { kind: "forge_restack"; headSha: string; ontoSha: string }
  | { kind: "retarget"; branch: string }
  | { kind: "record_approval"; headSha: string; diffHash: string | null }
  | { kind: "pin_approval"; headSha: string; diffHash: string | null }
  | { kind: "revoke_approval" }
  | { kind: "merge" }
  | { kind: "mark_merged" }
  | { kind: "fail"; reason: string };

function totalAttempts(task: Task): number {
  return Object.values(task.attemptsByStep).reduce((sum, count) => sum + count, 0);
}

function attemptsSinceResume(task: Task): TaskAttempt[] {
  return task.attempts.slice(task.attempts.length - totalAttempts(task));
}

export function completedReviews(task: Task): number {
  return attemptsSinceResume(task).filter((attempt) => attempt.step === "review" && attempt.error === null).length;
}

function trailingReviewCycles(task: Task): number {
  const attempts = attemptsSinceResume(task);
  let cycles = 0;
  for (let i = attempts.length - 1; i >= 0; i--) {
    const attempt = attempts[i];
    if (!REVIEW_CYCLE_STEPS.includes(attempt.step)) break;
    if (attempt.step === "address_comments" && attempt.error === null) cycles += 1;
  }
  return cycles;
}

function reviewCycleExhausted(task: Task, step: TaskStep): boolean {
  if (step !== "address_comments") return false;
  if (APPROVAL_STAGE_PHASES.includes(task.phase)) return false;
  return trailingReviewCycles(task) >= REVIEW_CYCLE_CAP;
}

function spawn(
  task: Task,
  step: TaskStep,
  headShaBefore: string | null = null,
  diffHashBefore: string | null = null,
): TaskDecision {
  if (totalAttempts(task) >= TOTAL_SPAWN_CAP) {
    return {
      kind: "fail",
      reason: `Task hit the total spawn cap of ${TOTAL_SPAWN_CAP} agent attempts (next step would have been '${step}')`,
    };
  }
  if (PER_STEP_CAPPED_STEPS.includes(step) && task.attemptsByStep[step] >= PER_STEP_SPAWN_CAP) {
    return {
      kind: "fail",
      reason: `Step '${step}' hit its spawn cap of ${PER_STEP_SPAWN_CAP} attempts without the task advancing`,
    };
  }
  if (reviewCycleExhausted(task, step)) {
    return {
      kind: "fail",
      reason: `Review and comment-addressing cycled ${REVIEW_CYCLE_CAP} times without the PR/MR becoming ready for approval — resolve the remaining threads by hand, then resume the task`,
    };
  }
  return { kind: "spawn", step, headShaBefore, diffHashBefore };
}

export const WAITING_FOR_PARENT: TaskDecision = { kind: "noop", phase: "waiting_release" };
const REBASING: TaskDecision = { kind: "noop", phase: "rebasing" };

function waitKeepingApprovalStage(task: Task, phase: TaskPhase): TaskDecision {
  return { kind: "noop", phase: APPROVAL_STAGE_PHASES.includes(task.phase) ? task.phase : phase };
}

export function isReleasing(task: Task): boolean {
  return (task.releaseCandidate?.releasing ?? null) !== null;
}

function rebaseDecision(task: Task, reviewRequest: RepoReviewRequest, stack: StackContext): TaskDecision | null {
  if (!reviewRequest.mergeStateKnown) return null;
  const { headSha } = reviewRequest;
  const needsAgent = restackNeedsAgent(task) || reviewRequest.hasConflicts;
  if (!needsAgent && !reviewRequest.needsRebase) return null;
  if (stack.releaseInProgress && !isReleasing(task)) return waitKeepingApprovalStage(task, "waiting_release");
  if (!stack.parentSettled) return WAITING_FOR_PARENT;
  if (task.restack !== null && stack.position === "stacked" && isReleasing(task)) return WAITING_FOR_PARENT;
  const forgeCanRebase = task.releaseCandidate !== null || task.repoSource === "gitlab";
  if (needsAgent || !forgeCanRebase) return spawn(task, "rebase", headSha);
  const requested = task.forgeRebase?.headSha === headSha ? task.forgeRebase : null;
  if (requested === null) return { kind: "forge_rebase", headSha };
  if (reviewRequest.rebaseInProgress) return REBASING;
  const timedOut = stack.now().getTime() - timestampMs(requested.requestedAt) >= FORGE_REBASE_TIMEOUT_MS;
  return reviewRequest.rebaseError !== null || timedOut ? spawn(task, "rebase", headSha) : REBASING;
}

type LandingOutcome = "landed" | "restack" | "none";

async function landingOutcome(task: Task, reviewRequest: RepoReviewRequest, stack: StackContext): Promise<LandingOutcome> {
  const landing = task.releaseCandidate?.landing ?? null;
  if (stack.position !== "bottom" || landing === null || !isReleasing(task)) return "none";
  if (!reviewRequest.mergeStateKnown) return "none";
  const { headSha } = reviewRequest;
  if ((await stack.mainTipSha()) !== landing.mainSha) return "none";
  if (landing.headSha !== headSha && !(await stack.sameTree(landing.headSha, headSha))) return "none";
  const { refusedHeadSha } = landing;
  const refusedWhileBehind = refusedHeadSha === headSha && reviewRequest.needsRebase;
  if (!reviewRequest.hasConflicts && !refusedWhileBehind) return "landed";
  const restackSpent = refusedHeadSha !== null && refusedHeadSha !== headSha;
  if (restackSpent || task.repoSource !== "github" || !(await stack.mergesBySquash())) return "none";
  return "restack";
}

function ciAndRebaseDecision(task: Task, reviewRequest: RepoReviewRequest, stack: StackContext): TaskDecision | null {
  if (reviewRequest.ciState === "pending" || reviewRequest.ciState === "running") {
    return rebaseDecision(task, reviewRequest, stack) ?? { kind: "noop", phase: "waiting_ci" };
  }

  if (reviewRequest.ciState === "failed") {
    return spawn(task, "fix_ci", reviewRequest.headSha);
  }

  if (!reviewRequest.mergeStateKnown) {
    return waitKeepingApprovalStage(task, "waiting_ci");
  }

  return rebaseDecision(task, reviewRequest, stack);
}

export function unusableBodyReason(
  reviewRequest: RepoReviewRequest,
  { mayBeEmpty }: { mayBeEmpty: boolean } = { mayBeEmpty: false },
): string | null {
  const description = reviewRequest.body?.trim() ?? "";
  if (isStdinPlaceholderBody(description)) {
    return `${reviewRequest.reference}'s description is the stdin placeholder '${description}': an agent passed it to a command that does not read the body from stdin, so the real description was never posted`;
  }
  if (description === "" && !mayBeEmpty) {
    return `${reviewRequest.reference} has an empty description: the agent that opened it never posted the body it wrote`;
  }
  if (reviewRequest.hasPlaceholderComment) {
    return `${reviewRequest.reference} has a comment whose whole body is a stdin placeholder ('@-'): an agent passed it to a command that does not read the body from stdin, so the real comment was never posted`;
  }
  return null;
}

export function forkCannotStackReason(reference: string): string {
  return `${reference} comes from a fork, so its branch cannot be stacked with the other release candidates — merge it by hand`;
}

export function approvedSinceLastCancellation(
  task: Pick<Task, "approvalCancelledAt">,
  humanApprovedAt: string | null,
): boolean {
  if (humanApprovedAt === null) return false;
  return task.approvalCancelledAt === null || timestampMs(humanApprovedAt) > timestampMs(task.approvalCancelledAt);
}

function approvalDecision(task: Task, reviewRequest: RepoReviewRequest): TaskDecision {
  const { headSha } = reviewRequest;
  const diffHash = task.lastReviewedDiffHash;
  const approval = task.approval;
  if (approvedSinceLastCancellation(task, reviewRequest.humanApprovedAt)) {
    if (task.releaseCandidate === null && reviewRequest.fromFork) {
      return { kind: "fail", reason: forkCannotStackReason(reviewRequest.reference) };
    }
    return approval?.headSha === headSha ? { kind: "merge" } : { kind: "record_approval", headSha, diffHash };
  }
  if (approval === null) {
    return { kind: "noop", phase: "waiting_approval" };
  }
  if (approval.headSha === headSha) {
    return { kind: "revoke_approval" };
  }
  const carriesOver = approval.carriesTo === headSha || (diffHash !== null && diffHash === approval.diffHash);
  return carriesOver ? { kind: "pin_approval", headSha, diffHash } : { kind: "revoke_approval" };
}

export async function decide(
  task: Task,
  reviewRequest: RepoReviewRequest | null,
  getDiffHash: () => Promise<string | null>,
  stack: StackContext = STANDALONE_STACK,
): Promise<TaskDecision> {
  if (task.phase === "paused" || task.phase === "merged" || task.phase === "failed") {
    return { kind: "noop", phase: null };
  }

  if (task.activeContainerId) {
    throw new Error(`decide() called for task ${task.id} while an agent container is active`);
  }

  if (task.phase === "checking_closure") {
    throw new Error(`decide() called for task ${task.id} while it is checking whether its work item closed`);
  }

  if (!task.workItem && !task.reviewRequest) {
    if (reviewRequest) {
      throw new Error(`decide() received forge state for task ${task.id}, which has no work item yet`);
    }
    if (task.attemptsByStep.create_issue === 0) {
      return spawn(task, "create_issue");
    }
    const lastCreateIssueAttempt = [...task.attempts].reverse().find((attempt) => attempt.step === "create_issue");
    return {
      kind: "fail",
      reason: lastCreateIssueAttempt?.error
        ? `Issue-creation agent did not open an issue (attempt failed: ${lastCreateIssueAttempt.error})`
        : "Issue-creation agent finished without reporting a created issue URL",
    };
  }

  if (!task.reviewRequest) {
    if (reviewRequest) {
      throw new Error(`decide() received forge state for task ${task.id}, which has no linked PR/MR`);
    }
    if (task.attemptsByStep.implement === 0) {
      return spawn(task, "implement");
    }
    const lastImplementAttempt = [...task.attempts].reverse().find((attempt) => attempt.step === "implement");
    return {
      kind: "fail",
      reason: lastImplementAttempt?.error
        ? `Implement agent did not open a PR/MR (attempt failed: ${lastImplementAttempt.error})`
        : "Implement agent finished without opening a PR/MR",
    };
  }

  if (!reviewRequest) {
    throw new Error(`decide() called for task ${task.id} without the forge state of its linked PR/MR`);
  }

  if (reviewRequest.state === "merged") {
    return { kind: "mark_merged" };
  }

  if (reviewRequest.state === "closed") {
    return { kind: "fail", reason: `${reviewRequest.reference} was closed without being merged` };
  }

  const unusableBody = unusableBodyReason(reviewRequest, { mayBeEmpty: task.watchedRepoId !== null });
  if (unusableBody) {
    return { kind: "fail", reason: `${unusableBody}. Fix it by hand, then resume the task.` };
  }

  if (stack.desiredBase !== null && reviewRequest.targetBranch !== stack.desiredBase) {
    return stack.parentSettled ? { kind: "retarget", branch: stack.desiredBase } : WAITING_FOR_PARENT;
  }

  const landing = await landingOutcome(task, reviewRequest, stack);
  if (landing === "restack") {
    return { kind: "forge_restack", headSha: reviewRequest.headSha, ontoSha: task.releaseCandidate!.landing!.mainSha };
  }
  if (landing === "none") {
    const blocked = ciAndRebaseDecision(task, reviewRequest, stack);
    if (blocked) return blocked;
  }

  if (reviewRequest.headSha !== task.lastReviewedSha) {
    const diffHash = await getDiffHash();
    if (diffHash !== null && diffHash === task.lastReviewedDiffHash) {
      return { kind: "mark_reviewed", headSha: reviewRequest.headSha, diffHash };
    }
    return spawn(task, "review", reviewRequest.headSha, diffHash);
  }

  if (reviewRequest.hasUnresolvedComments) {
    return spawn(task, "address_comments", reviewRequest.headSha);
  }

  return approvalDecision(task, reviewRequest);
}

export function reachedApprovalStage(decision: TaskDecision): boolean {
  switch (decision.kind) {
    case "merge":
    case "record_approval":
    case "pin_approval":
    case "revoke_approval":
      return true;
    case "noop":
      return decision.phase === "waiting_approval";
    default:
      return false;
  }
}
