import type { ContainerCodeStatus, InstanceStatus } from "@crc/container-metadata-types";
import {
  buildClosureNoticePrompt,
  buildCreateIssuePrompt,
  buildFixCiPrompt,
  buildRebasePrompt,
  buildRestackPrompt,
  buildReviewCommentsPrompt,
  buildReviewRequestPrompt,
  buildStallPokePrompt,
  buildTaskImplementPrompt,
  IS_MATERIAL_PATH,
} from "@crc/shared/prompts";
import type {
  ManagedContainer,
  QuickPrompt,
  ReleaseState,
  RepoReviewRequest,
  RepoSource,
  RepoWorkItem,
  ResolvedConfigFile,
  ResolvedEnvironmentConfig,
  Task,
  TaskAttempt,
  TaskContainer,
  TaskSpawn,
  TaskStep,
  WatchedRepo,
} from "../types.js";
import {
  currentStageFirstAttemptIndex,
  isPoolTerminal,
  releaseCandidateStack,
  releaseCooldownEndsAt,
  releaseSlice,
  TASK_STEPS,
} from "../types.js";
import type { Forge } from "../forge/index.js";
import type { TaskStore } from "./store.js";
import { approvalCoversHead, withdrawApproval } from "./approval.js";
import { findMissingConfig, findUnfinishedInstance, makeNewTask } from "./new-task.js";
import type { QuickPromptStore } from "./quick-prompt-store.js";
import {
  captureFinishedAttemptLink,
  captureProvisionalLink,
  dropUncorroboratedLink,
  updateQuickPrompt,
} from "./review-request-link.js";
import { phaseAfterMerge } from "./resume.js";
import { checkWatchedRepos } from "./watched-repos.js";
import type { WatchedRepoStore } from "./watched-repo-store.js";
import {
  completedReviews,
  decide,
  isReleasing,
  NIT_THREAD_REVIEW_LIMIT,
  reachedApprovalStage,
  STANDALONE_STACK,
  type StackContext,
  type TaskDecision,
  WAITING_FOR_PARENT,
} from "./decide.js";
import { enterReleaseCandidates, requireRestack, restackNeedsAgent, startRelease } from "./release-candidates.js";

export const TASK_TICK_INTERVAL_MS = 30_000;
export const STALL_POKE_INTERVAL_MS = 30 * 60 * 1000;
export const ATTEMPT_MAX_LIFETIME_MS = 24 * 60 * 60 * 1000;
export const MAX_CONSECUTIVE_ERRORS = 5;
export const CLOSURE_GRACE_MS = 2 * 60 * 1000;
export const HELD_CONTAINER_SUFFIX = "; its container was kept so the agent can be inspected or prompted from the terminal";
const MATERIALITY_REPORTING_STEPS: readonly TaskStep[] = ["implement", "rebase", "fix_ci", "address_comments"];

export interface SchedulerDeps {
  store: TaskStore;
  quickPrompts: QuickPromptStore;
  watchedRepos: WatchedRepoStore;
  getForge(source: RepoSource): Forge;
  loadConfigurations(): Promise<ResolvedConfigFile>;
  getContainer(id: string): Promise<ManagedContainer | null>;
  createContainer(
    appConfig: ResolvedConfigFile,
    config: ResolvedEnvironmentConfig,
    repoFullName: string,
    repoSource: RepoSource,
    options: { initialPrompt: string; task: TaskSpawn },
  ): Promise<ManagedContainer>;
  listTaskContainers(): Promise<TaskContainer[]>;
  removeContainer(id: string): Promise<void>;
  getContainerLogTail(id: string): Promise<string>;
  fetchInstanceStatus(containerName: string): Promise<InstanceStatus>;
  fetchCodeStatus(containerName: string): Promise<ContainerCodeStatus>;
  pokeAgent(containerId: string, message: string): Promise<void>;
  broadcastTaskUpdated(task: Task): void;
  broadcastQuickPromptUpdated(prompt: QuickPrompt): void;
  broadcastWatchedRepoUpdated(watch: WatchedRepo): void;
  now(): Date;
}

export interface TickLookups {
  openReviewRequests(repo: Pick<Task, "repoSource" | "repoFullName">): Promise<RepoReviewRequest[]>;
  configNames(): Promise<Set<string>>;
}

function diffHashFetcher(forge: Forge, task: Task): () => Promise<string | null> {
  return () => {
    if (!task.reviewRequest) {
      throw new Error(`Task ${task.id} has no linked PR/MR to fetch a diff for`);
    }
    return forge.getDiffHash(task.repoFullName, task.reviewRequest.id);
  };
}

function isLive(task: Task): boolean {
  return task.phase !== "merged" && task.phase !== "failed";
}

function isSchedulable(task: Task): boolean {
  return isLive(task) && task.phase !== "paused";
}

function saveTask(deps: SchedulerDeps, task: Task): void {
  deps.store.save(task);
  deps.broadcastTaskUpdated(task);
}

function clearTaskError(task: Task): boolean {
  if (task.error === null && task.consecutiveErrors === 0) return false;
  task.error = null;
  task.consecutiveErrors = 0;
  return true;
}

async function recordTaskError(deps: SchedulerDeps, task: Task, err: unknown): Promise<void> {
  const message = err instanceof Error ? err.message : String(err);
  console.error(`Task ${task.id} error:`, err);
  task.consecutiveErrors += 1;
  task.error = message;

  if (task.consecutiveErrors >= MAX_CONSECUTIVE_ERRORS) {
    const reason = `Failed after ${MAX_CONSECUTIVE_ERRORS} consecutive errors, most recently: ${message}`;
    if (task.activeContainerId) {
      await holdAttempt(deps, task, task.attempts.length - 1, `${reason}${HELD_CONTAINER_SUFFIX}`);
      return;
    }
    task.phase = "failed";
    task.error = reason;
  }

  saveTask(deps, task);
}

async function captureAttemptLog(deps: SchedulerDeps, task: Task, attemptIndex: number, containerId: string): Promise<void> {
  try {
    deps.store.writeAttemptLog(task.id, attemptIndex, await deps.getContainerLogTail(containerId));
  } catch (err) {
    console.error(`Task ${task.id}: could not capture log tail of attempt ${attemptIndex}:`, err);
  }
}

async function holdAttempt(deps: SchedulerDeps, task: Task, attemptIndex: number, reason: string): Promise<void> {
  const attempt = task.attempts[attemptIndex];
  if (!attempt.containerId || attempt.containerId !== task.activeContainerId) {
    throw new Error(`Task ${task.id}: cannot hold attempt ${attemptIndex}, it is not the task's active container`);
  }
  await captureAttemptLog(deps, task, attemptIndex, attempt.containerId);
  attempt.error = reason;
  task.phase = "failed";
  task.error = reason;
  saveTask(deps, task);
}

function finishAttempt(deps: SchedulerDeps, task: Task, attempt: TaskAttempt, error: string | null): void {
  attempt.finishedAt = deps.now().toISOString();
  attempt.error = error;
  if (error === null && attempt.step === "review") {
    task.lastReviewedSha = attempt.headShaBefore;
    task.lastReviewedDiffHash = attempt.diffHashBefore;
  }
  task.activeContainerId = null;
  task.activeStep = null;
}

function captureCreatedIssueUrl(task: Task, codeStatus: ContainerCodeStatus): void {
  if (task.createdIssueUrl || !codeStatus.createdIssueUrl) return;
  task.createdIssueUrl = codeStatus.createdIssueUrl;
}

function captureContainerLinks(
  deps: SchedulerDeps,
  task: Task,
  attempt: TaskAttempt,
  codeStatus: ContainerCodeStatus,
): void {
  if (attempt.step === "create_issue") {
    captureCreatedIssueUrl(task, codeStatus);
    return;
  }
  captureFinishedAttemptLink(deps, task, attempt, codeStatus);
  if (MATERIALITY_REPORTING_STEPS.includes(attempt.step)) {
    attempt.isMaterial = codeStatus.isMaterialChange;
  }
}

function missingDeliverableReason(task: Task, attempt: TaskAttempt): string | null {
  if (attempt.step === "create_issue" && task.createdIssueUrl === null) {
    return "Issue-creation agent finished without reporting a created issue URL";
  }
  if (attempt.step === "implement" && task.reviewRequest === null) {
    return "Implement agent finished without opening a PR/MR";
  }
  if (MATERIALITY_REPORTING_STEPS.includes(attempt.step) && attempt.isMaterial === null) {
    return `Agent finished without writing true/false to ${IS_MATERIAL_PATH}`;
  }
  return null;
}

function normaliseWorkItemUrl(url: string): string | null {
  let parsed: URL;
  try {
    parsed = new URL(url);
  } catch {
    return null;
  }
  return `${parsed.hostname.toLowerCase()}${parsed.pathname.replace(/\/+$/, "")}`;
}

function failTask(deps: SchedulerDeps, task: Task, reason: string): void {
  task.phase = "failed";
  task.error = reason;
  saveTask(deps, task);
}

async function findOpenWorkItem(forge: Forge, repoFullName: string, wanted: string): Promise<RepoWorkItem | null> {
  const items = await forge.listWorkItems(repoFullName);
  return items.find((candidate) => normaliseWorkItemUrl(candidate.url) === wanted) ?? null;
}

async function adoptCreatedIssue(deps: SchedulerDeps, forge: Forge, task: Task, createdIssueUrl: string): Promise<void> {
  const wanted = normaliseWorkItemUrl(createdIssueUrl);
  if (wanted === null) {
    failTask(deps, task, `Issue-creation agent reported '${createdIssueUrl}', which is not a URL`);
    return;
  }
  const item = await findOpenWorkItem(forge, task.repoFullName, wanted);
  if (!item) {
    failTask(deps, task, `Created issue ${createdIssueUrl} is not among the repository's open work items`);
    return;
  }
  task.workItem = item;
  clearTaskError(task);
  saveTask(deps, task);
}

function sourceBranchOf(task: Task): string {
  if (!task.reviewRequest) {
    throw new Error(`Release candidate ${task.id} has no linked PR/MR`);
  }
  return task.reviewRequest.sourceBranch;
}

async function mergesBySquash(deps: SchedulerDeps): Promise<boolean> {
  return (await deps.loadConfigurations()).merge_method === "squash";
}

async function markReviewRequestMerged(deps: SchedulerDeps, task: Task): Promise<void> {
  if (task.releaseCandidate !== null) {
    const dependants = releaseCandidateStack(deps.store.list(), task).filter((candidate) => candidate.id !== task.id);
    if (dependants.length > 0 && (await mergesBySquash(deps))) {
      for (const dependant of dependants) {
        requireRestack(dependant, [sourceBranchOf(task)], deps.now(), task.repoSource === "gitlab");
        saveTask(deps, dependant);
      }
    }
  }
  task.phase = phaseAfterMerge(task);
  task.mergedAt = deps.now().toISOString();
  task.approval = null;
  task.releaseCandidate = null;
  task.restack = null;
  clearTaskError(task);
  saveTask(deps, task);
}

function startNextStage(deps: SchedulerDeps, task: Task, workItem: RepoWorkItem): void {
  if (!task.reviewRequest || task.mergedAt === null) {
    throw new Error(`Task ${task.id} cannot start a new stage before its PR/MR has merged`);
  }
  const firstAttemptIndex = currentStageFirstAttemptIndex(task);
  task.completedStages.push({
    reviewRequest: task.reviewRequest,
    startedAt: task.stageStartedAt,
    mergedAt: task.mergedAt,
    firstAttemptIndex,
    attemptCount: task.attempts.length - firstAttemptIndex,
  });
  task.workItem = workItem;
  task.reviewRequest = null;
  task.lastReviewedSha = null;
  task.lastReviewedDiffHash = null;
  task.approval = null;
  task.approvalCancelledAt = null;
  task.forgeRebase = null;
  task.mergedAt = null;
  task.attemptsByStep = Object.fromEntries(TASK_STEPS.map((step) => [step, 0])) as Record<TaskStep, number>;
  task.consecutiveErrors = 0;
  task.error = null;
  task.stageStartedAt = deps.now().toISOString();
  task.phase = "spawning";
  saveTask(deps, task);
}

async function checkWorkItemClosure(deps: SchedulerDeps, forge: Forge, task: Task): Promise<void> {
  if (!task.workItem || task.mergedAt === null) {
    throw new Error(`Task ${task.id} is checking issue closure without a work item or merge time`);
  }
  const wanted = normaliseWorkItemUrl(task.workItem.url);
  if (wanted === null) {
    throw new Error(`Task ${task.id}'s work item URL '${task.workItem.url}' is not a URL`);
  }
  const openItem = await findOpenWorkItem(forge, task.repoFullName, wanted);
  if (!openItem) {
    task.phase = "merged";
    clearTaskError(task);
    saveTask(deps, task);
    return;
  }
  if (deps.now().getTime() - Date.parse(task.mergedAt) < CLOSURE_GRACE_MS) {
    if (clearTaskError(task)) saveTask(deps, task);
    return;
  }
  startNextStage(deps, task, openItem);
}

function latestTime(...timestamps: Array<string | null>): number {
  return Math.max(...timestamps.filter((t): t is string => t !== null).map((t) => Date.parse(t)));
}

function isSettledState(status: InstanceStatus | null): boolean {
  return status?.state === "waiting" || status?.state === "finished";
}

function isStalled(attempt: TaskAttempt, status: InstanceStatus | null, now: number): boolean {
  if (isSettledState(status)) return false;
  const lastSignOfLife = latestTime(attempt.startedAt, attempt.resumedAt, attempt.lastPokedAt, attempt.closureNotice?.sentAt ?? null, status?.lastActivityAt ?? status?.updatedAt ?? null);
  return now - lastSignOfLife >= STALL_POKE_INTERVAL_MS;
}

function hasOutlivedLifetime(attempt: TaskAttempt, status: InstanceStatus | null, now: number): boolean {
  if (isSettledState(status)) return false;
  return now - latestTime(attempt.startedAt, attempt.resumedAt) >= ATTEMPT_MAX_LIFETIME_MS;
}

function pluralise(count: number, noun: string): string {
  return `${count} ${noun}${count === 1 ? "" : "s"}`;
}

async function sendClosureNotice(deps: SchedulerDeps, task: Task, attempt: TaskAttempt, containerId: string): Promise<void> {
  if (!task.workItem || !task.reviewRequest) {
    throw new Error(`Task ${task.id} finished an implement attempt without a work item and a PR/MR to compare`);
  }
  const closingReferences = await deps
    .getForge(task.repoSource)
    .getClosingWorkItemReferences(task.repoFullName, task.reviewRequest.id);
  const closesWorkItem = closingReferences.includes(task.workItem.reference);
  await deps.pokeAgent(
    containerId,
    buildClosureNoticePrompt(task.repoSource, task.reviewRequest, task.workItem, closesWorkItem),
  );
  attempt.closureNotice = { closesWorkItem, sentAt: deps.now().toISOString() };
  attempt.finishedObservation = null;
  clearTaskError(task);
  saveTask(deps, task);
}

async function captureLinkWhileRunning(
  deps: SchedulerDeps,
  task: Task,
  attempt: TaskAttempt,
  containerName: string,
): Promise<void> {
  if (attempt.step !== "implement" || task.reviewRequest !== null) return;
  let codeStatus: ContainerCodeStatus;
  try {
    codeStatus = await deps.fetchCodeStatus(containerName);
  } catch (err) {
    console.error(`Task ${task.id}: could not look for a PR/MR opened by the running agent:`, err);
    return;
  }
  if (deps.store.get(task.id) !== task) return;
  if (captureProvisionalLink(deps, task, codeStatus)) saveTask(deps, task);
}

async function evaluateActiveAgent(deps: SchedulerDeps, task: Task): Promise<"settle" | "evaluate"> {
  const attemptIndex = task.attempts.length - 1;
  const attempt = task.attempts[attemptIndex];
  const containerId = task.activeContainerId;
  if (!containerId || !attempt || attempt.containerId !== containerId) {
    throw new Error(`Task ${task.id} has an active container but no matching attempt record`);
  }

  const container = await deps.getContainer(containerId);
  if (!container) {
    await dropUncorroboratedLink(deps, task, attempt);
    if (deps.store.get(task.id) !== task) return "settle";
    finishAttempt(deps, task, attempt, "Agent container disappeared unexpectedly");
    saveTask(deps, task);
    return "evaluate";
  }

  if (container.status === "restarting") {
    return "settle";
  }

  if (container.status !== "running") {
    await dropUncorroboratedLink(deps, task, attempt);
    if (deps.store.get(task.id) !== task) return "settle";
    await captureAttemptLog(deps, task, attemptIndex, containerId);
    await deps.removeContainer(containerId);
    finishAttempt(deps, task, attempt, `Agent container stopped unexpectedly (status: ${container.status})`);
    saveTask(deps, task);
    return "evaluate";
  }

  let status: InstanceStatus | null;
  try {
    status = await deps.fetchInstanceStatus(container.name);
  } catch (err) {
    console.error(`Task ${task.id}: container metadata server unreachable, waiting:`, err);
    status = null;
  }

  const now = deps.now();
  if (hasOutlivedLifetime(attempt, status, now.getTime())) {
    try {
      captureContainerLinks(deps, task, attempt, await deps.fetchCodeStatus(container.name));
    } catch (err) {
      console.error(`Task ${task.id}: could not capture code status before failing the stalled attempt:`, err);
    }
    await holdAttempt(
      deps,
      task,
      attemptIndex,
      `Attempt still not finished after ${pluralise(Math.round(ATTEMPT_MAX_LIFETIME_MS / 3_600_000), "hour")} (poked ${pluralise(attempt.pokeCount, "time")})${HELD_CONTAINER_SUFFIX}`,
    );
    return "settle";
  }

  if (isStalled(attempt, status, now.getTime())) {
    const pendingTasks = status?.state === "awaiting-background" ? status.pendingTasks ?? [] : null;
    await deps.pokeAgent(containerId, buildStallPokePrompt(pendingTasks, Math.round(STALL_POKE_INTERVAL_MS / 60_000)));
    attempt.pokeCount += 1;
    attempt.lastPokedAt = now.toISOString();
    clearTaskError(task);
    saveTask(deps, task);
  }

  if (status === null) {
    return "settle";
  }

  if (status.state !== "finished") {
    if (attempt.finishedObservation) {
      attempt.finishedObservation = null;
      saveTask(deps, task);
    }
    await captureLinkWhileRunning(deps, task, attempt, container.name);
    return "settle";
  }

  const codeStatus = await deps.fetchCodeStatus(container.name);
  const previousObservation = attempt.finishedObservation ?? null;
  if (previousObservation === null || previousObservation.headSha !== codeStatus.headSha) {
    attempt.finishedObservation = { headSha: codeStatus.headSha, observedAt: deps.now().toISOString() };
    if (attempt.step === "implement") captureProvisionalLink(deps, task, codeStatus);
    saveTask(deps, task);
    return "settle";
  }

  captureContainerLinks(deps, task, attempt, codeStatus);
  const missingDeliverable = missingDeliverableReason(task, attempt);
  if (missingDeliverable !== null) {
    await holdAttempt(deps, task, attemptIndex, `${missingDeliverable}${HELD_CONTAINER_SUFFIX}`);
    return "settle";
  }
  if (attempt.step === "implement" && attempt.closureNotice === null) {
    await sendClosureNotice(deps, task, attempt, containerId);
    return "settle";
  }
  if (attempt.isMaterial === true) {
    await withdrawApproval(deps.getForge(task.repoSource), task, deps.now());
    saveTask(deps, task);
  }
  deps.store.writeAttemptLog(task.id, attemptIndex, await deps.getContainerLogTail(containerId));
  await deps.removeContainer(containerId);
  finishAttempt(deps, task, attempt, null);
  if (attempt.step === "rebase" && task.restack !== null && attempt.startedAt >= task.restack.requestedAt) {
    task.restack = null;
  }
  if (attempt.isMaterial === false && approvalCoversHead(task.approval, attempt.headShaBefore)) {
    task.approval.carriesTo = codeStatus.headSha;
    task.approval.rebasingFrom = null;
  }
  clearTaskError(task);
  saveTask(deps, task);
  return "settle";
}

function buildStepPrompt(step: TaskStep, task: Task, reviewRequest: RepoReviewRequest | null): string {
  if (step === "create_issue") {
    if (task.sourceText === null) {
      throw new Error(`Task ${task.id} has no source text to create an issue from`);
    }
    return buildCreateIssuePrompt(task.sourceText, task.repoSource);
  }
  if (step === "implement") {
    if (!task.workItem) {
      throw new Error(`Task ${task.id} has no work item to implement`);
    }
    return buildTaskImplementPrompt(
      task.workItem,
      task.repoSource,
      task.completedStages.map((stage) => stage.reviewRequest.url),
    );
  }
  if (!reviewRequest) {
    throw new Error(`Step '${step}' requires the forge state of the task's PR/MR`);
  }
  switch (step) {
    case "review":
      return buildReviewRequestPrompt(
        reviewRequest,
        completedReviews(task) < NIT_THREAD_REVIEW_LIMIT ? "threads" : "comment",
      );
    case "address_comments":
      return buildReviewCommentsPrompt(reviewRequest);
    case "rebase":
      return task.restack === null
        ? buildRebasePrompt(reviewRequest)
        : buildRestackPrompt(reviewRequest, task.restack.excludeBranches);
    case "fix_ci":
      return buildFixCiPrompt(reviewRequest);
  }
}

async function spawnAgent(
  deps: SchedulerDeps,
  task: Task,
  decision: Extract<TaskDecision, { kind: "spawn" }>,
  reviewRequest: RepoReviewRequest | null,
): Promise<void> {
  const configName = task.configByStep[decision.step];
  const configs = await deps.loadConfigurations();
  const config = configs.configurations.find((c) => c.name === configName);
  if (!config) {
    throw new Error(`Configuration '${configName}' for step '${decision.step}' not found`);
  }

  const prompt = buildStepPrompt(decision.step, task, reviewRequest);

  if (task.phase !== "spawning") {
    task.phase = "spawning";
    saveTask(deps, task);
  }

  const spawn: TaskSpawn = {
    taskId: task.id,
    step: decision.step,
    headShaBefore: decision.headShaBefore,
    diffHashBefore: decision.diffHashBefore,
  };
  const container = await deps.createContainer(configs, config, task.repoFullName, task.repoSource, {
    initialPrompt: prompt,
    task: spawn,
  });

  if (!deps.store.get(task.id)) {
    await deps.removeContainer(container.id);
    return;
  }

  recordSpawnedAgent(deps, task, container, spawn, deps.now().toISOString());
}

function recordSpawnedAgent(
  deps: SchedulerDeps,
  task: Task,
  container: ManagedContainer,
  spawn: TaskSpawn,
  startedAt: string,
): void {
  task.attempts.push({
    step: spawn.step,
    containerId: container.id,
    headShaBefore: spawn.headShaBefore,
    diffHashBefore: spawn.diffHashBefore,
    startedAt,
    finishedAt: null,
    finishedObservation: null,
    error: null,
    pokeCount: 0,
    lastPokedAt: null,
    resumedAt: null,
    isMaterial: null,
    closureNotice: null,
  });
  task.attemptsByStep[spawn.step] += 1;
  task.activeContainerId = container.id;
  task.activeStep = spawn.step;
  if (task.phase !== "paused") {
    task.phase = "agent_running";
  }
  clearTaskError(task);
  saveTask(deps, task);
}

function orphanReason(container: ManagedContainer, task: Task, attempt: TaskAttempt | undefined): string | null {
  if (attempt) return "its attempt already finished";
  if (task.activeContainerId) return `task ${task.id} is running another agent`;
  if (!isLive(task)) return `task ${task.id} is ${task.phase}`;
  if (container.status === "created") return "it never started";
  return null;
}

async function removeOrphanedContainer(deps: SchedulerDeps, container: ManagedContainer, reason: string): Promise<void> {
  console.warn(`Removing orphaned agent container ${container.name}: ${reason}`);
  try {
    await deps.removeContainer(container.id);
  } catch (err) {
    console.error(`Failed to remove orphaned agent container ${container.name}:`, err);
  }
}

async function reconcileTaskContainers(deps: SchedulerDeps): Promise<void> {
  for (const { container, spawn } of await deps.listTaskContainers()) {
    if (!spawn) {
      await removeOrphanedContainer(deps, container, "its task label is unreadable");
      continue;
    }

    const task = deps.store.get(spawn.taskId);
    if (!task) {
      await removeOrphanedContainer(deps, container, `task ${spawn.taskId} no longer exists`);
      continue;
    }

    const attempt = task.attempts.find((a) => a.containerId === container.id);
    if (attempt && task.activeContainerId === container.id) continue;

    const reason = orphanReason(container, task, attempt);
    if (reason !== null) {
      await removeOrphanedContainer(deps, container, reason);
      continue;
    }

    console.warn(
      `Task ${task.id}: adopting agent container ${container.name} for step '${spawn.step}' whose spawn was not recorded`,
    );
    recordSpawnedAgent(deps, task, container, spawn, container.createdAt);
  }
}

function adoptRebasedHead(deps: SchedulerDeps, task: Task, reviewRequest: RepoReviewRequest): void {
  const approval = task.approval;
  if (approval === null || approval.rebasingFrom === null || approval.rebasingFrom === reviewRequest.headSha) return;
  approval.carriesTo = reviewRequest.headSha;
  approval.rebasingFrom = null;
  saveTask(deps, task);
}

function settleForgeRebase(deps: SchedulerDeps, task: Task, reviewRequest: RepoReviewRequest): void {
  if (task.forgeRebase === null) return;
  const headMoved = task.forgeRebase.headSha !== reviewRequest.headSha;
  const upToDate = reviewRequest.mergeStateKnown && !reviewRequest.needsRebase;
  if (!headMoved && !upToDate) return;
  if (task.restack !== null && !task.restack.agentRequired && task.restack.requestedAt <= task.forgeRebase.requestedAt) {
    task.restack = null;
  }
  task.forgeRebase = null;
  saveTask(deps, task);
}

type RepoRef = Pick<Task, "repoSource" | "repoFullName">;

interface RepoPass {
  mergeReady: Map<string, RepoReviewRequest>;
  releaseStates: Map<string, ReleaseState>;
}

function blocksRelease(task: Task): boolean {
  return !isSchedulable(task) || task.approval === null;
}

function canMergeNow(task: Task): boolean {
  return !blocksRelease(task) && task.activeContainerId === null;
}

function abortBrokenRelease(deps: SchedulerDeps, repo: RepoRef): void {
  const stack = releaseCandidateStack(deps.store.list(), repo);
  const releasing = stack.filter(isReleasing);
  if (releasing.length === 0) return;
  if (isReleasing(stack[0]) && !releasing.some(blocksRelease)) return;
  for (const member of releasing) {
    member.releaseCandidate!.releasing = null;
    saveTask(deps, member);
  }
}

function hasCooledDown(task: Task, now: Date): boolean {
  return task.approval !== null && now.getTime() >= releaseCooldownEndsAt(task.approval);
}

function startReleaseIfReady(deps: SchedulerDeps, stack: Task[], pass: RepoPass): void {
  const now = deps.now();
  const slice = releaseSlice(stack);
  if (slice.length === 0 || !isPoolTerminal(stack)) return;
  if (!slice.every((member) => pass.mergeReady.has(member.id) && canMergeNow(member) && hasCooledDown(member, now))) return;
  startRelease(slice, now);
  for (const member of slice) saveTask(deps, member);
}

function isHeldByParent(deps: SchedulerDeps, task: Task, pass: RepoPass): boolean {
  const stack = releaseCandidateStack(deps.store.list(), task);
  const parent = stack[stack.findIndex((candidate) => candidate.id === task.id) - 1];
  if (!parent) return false;
  return !isSchedulable(parent) || pass.releaseStates.get(parent.id) === "blocked";
}

function evaluatedReleaseState(
  deps: SchedulerDeps,
  task: Task,
  decision: TaskDecision,
  stack: StackContext,
  pass: RepoPass,
): ReleaseState {
  if (pass.mergeReady.has(task.id)) return "releasable";
  const reachedApproval = reachedApprovalStage(decision);
  if (!stack.parentSettled) {
    const waiting = reachedApproval || decision === WAITING_FOR_PARENT;
    return waiting && isHeldByParent(deps, task, pass) ? "blocked" : "pending";
  }
  const unapproved = decision.kind === "revoke_approval" || decision.kind === "noop";
  return reachedApproval && unapproved && !restackNeedsAgent(task) ? "awaiting_approval" : "pending";
}

function recordReleaseStates(deps: SchedulerDeps, repo: RepoRef, evaluated: Map<string, ReleaseState>): void {
  for (const member of releaseCandidateStack(deps.store.list(), repo)) {
    const state = evaluated.get(member.id) ?? "pending";
    if (member.releaseCandidate!.state === state) continue;
    member.releaseCandidate!.state = state;
    saveTask(deps, member);
  }
}

async function mergeReviewRequest(
  deps: SchedulerDeps,
  forge: Forge,
  task: Task,
  reviewRequest: RepoReviewRequest,
): Promise<void> {
  task.phase = "merging";
  saveTask(deps, task);
  let mergeSha: string;
  try {
    mergeSha = await forge.merge(task.repoFullName, sourceReviewRequestId(task));
  } catch (err) {
    recordRefusedLanding(deps, task, reviewRequest.headSha);
    throw err;
  }
  const next = releaseCandidateStack(deps.store.list(), task)[1];
  await markReviewRequestMerged(deps, task);
  const verified = next?.releaseCandidate?.verified ?? null;
  if (!next?.releaseCandidate || verified === null || verified.parentHeadSha === null) return;
  const sameContent = async (shaA: string, shaB: string) =>
    shaA === shaB || (await forge.haveSameTree(task.repoFullName, shaA, shaB));
  const mergedHeadSha = reviewRequest.headSha;
  try {
    if (!(await sameContent(verified.parentHeadSha, mergedHeadSha)) || !(await sameContent(mergeSha, mergedHeadSha))) return;
  } catch (err) {
    await recordTaskError(deps, next, err);
    return;
  }
  next.releaseCandidate.landing = { mainSha: mergeSha, headSha: verified.headSha, refusedHeadSha: null };
  saveTask(deps, next);
}

function recordRefusedLanding(deps: SchedulerDeps, task: Task, headSha: string): void {
  const candidate = task.releaseCandidate;
  if (!candidate?.landing) return;
  candidate.landing = candidate.landing.refusedHeadSha === null ? { ...candidate.landing, refusedHeadSha: headSha } : null;
  saveTask(deps, task);
}

function sourceReviewRequestId(task: Task): string {
  if (!task.reviewRequest) {
    throw new Error(`Task ${task.id} has no linked PR/MR`);
  }
  return task.reviewRequest.id;
}

function isReleasingBottom(deps: SchedulerDeps, task: Task): boolean {
  return isReleasing(task) && releaseCandidateStack(deps.store.list(), task)[0]?.id === task.id;
}

function queueForRelease(deps: SchedulerDeps, task: Task): void {
  enterReleaseCandidates(task, deps.now());
  task.phase = "waiting_release";
  if (!isReleasingBottom(deps, task)) clearTaskError(task);
  saveTask(deps, task);
}

async function executeDecision(
  deps: SchedulerDeps,
  forge: Forge,
  task: Task,
  decision: TaskDecision,
  reviewRequest: RepoReviewRequest | null,
): Promise<void> {
  switch (decision.kind) {
    case "noop": {
      let changed = clearTaskError(task);
      if (decision.phase !== null && task.phase !== decision.phase) {
        task.phase = decision.phase;
        changed = true;
      }
      if (changed) saveTask(deps, task);
      return;
    }
    case "mark_reviewed": {
      task.lastReviewedSha = decision.headSha;
      task.lastReviewedDiffHash = decision.diffHash;
      clearTaskError(task);
      saveTask(deps, task);
      return;
    }
    case "mark_merged": {
      await markReviewRequestMerged(deps, task);
      return;
    }
    case "retarget": {
      await forge.retarget(task.repoFullName, sourceReviewRequestId(task), decision.branch);
      task.phase = "waiting_ci";
      clearTaskError(task);
      saveTask(deps, task);
      return;
    }
    case "fail": {
      failTask(deps, task, decision.reason);
      return;
    }
    case "forge_rebase": {
      await forge.rebase(task.repoFullName, task.reviewRequest!.id);
      if (approvalCoversHead(task.approval, decision.headSha)) {
        task.approval.carriesTo = null;
        task.approval.rebasingFrom = decision.headSha;
      }
      task.forgeRebase = { headSha: decision.headSha, requestedAt: deps.now().toISOString() };
      task.phase = "rebasing";
      clearTaskError(task);
      saveTask(deps, task);
      return;
    }
    case "forge_restack": {
      const landing = task.releaseCandidate?.landing;
      if (!landing) {
        throw new Error(`Task ${task.id} cannot be restacked without a release-candidate landing`);
      }
      const { headSha, ontoSha } = decision;
      const restackedSha = await forge.restackOnto(task.repoFullName, sourceReviewRequestId(task), { headSha, ontoSha });
      task.releaseCandidate!.landing = { ...landing, headSha: restackedSha, refusedHeadSha: headSha };
      if (task.lastReviewedSha === headSha) task.lastReviewedSha = restackedSha;
      if (approvalCoversHead(task.approval, headSha)) {
        task.approval.carriesTo = restackedSha;
        task.approval.rebasingFrom = null;
      }
      task.restack = null;
      task.phase = "rebasing";
      clearTaskError(task);
      saveTask(deps, task);
      return;
    }
    case "record_approval": {
      task.approval = {
        approvedAt: task.approval?.approvedAt ?? deps.now().toISOString(),
        headSha: decision.headSha,
        diffHash: decision.diffHash,
        carriesTo: null,
        rebasingFrom: null,
      };
      queueForRelease(deps, task);
      return;
    }
    case "pin_approval": {
      await forge.approve(task.repoFullName, task.reviewRequest!.id, decision.headSha);
      task.approval = {
        ...task.approval!,
        headSha: decision.headSha,
        diffHash: decision.diffHash,
        carriesTo: null,
        rebasingFrom: null,
      };
      queueForRelease(deps, task);
      return;
    }
    case "revoke_approval": {
      await withdrawApproval(forge, task, deps.now());
      task.phase = "waiting_approval";
      clearTaskError(task);
      saveTask(deps, task);
      return;
    }
    case "merge": {
      queueForRelease(deps, task);
      return;
    }
    case "spawn": {
      await spawnAgent(deps, task, decision, reviewRequest);
      return;
    }
  }
}

interface SettledCandidate {
  headSha: string;
}

function inStackOrder(deps: SchedulerDeps, group: Task[]): Task[] {
  const stackIds = releaseCandidateStack(deps.store.list(), group[0]).map((candidate) => candidate.id);
  const rank = (task: Task) => {
    const index = stackIds.indexOf(task.id);
    return index === -1 ? stackIds.length : index;
  };
  return [...group].sort((a, b) => rank(a) - rank(b));
}

async function stackContextFor(
  deps: SchedulerDeps,
  forge: Forge,
  task: Task,
  settled: Map<string, SettledCandidate>,
  defaultBranch: () => Promise<string>,
): Promise<{ stack: StackContext; parentHeadSha: string | null }> {
  const mainTipSha = async () => forge.getBranchSha(task.repoFullName, await defaultBranch());
  const sameTree = (shaA: string, shaB: string) => forge.haveSameTree(task.repoFullName, shaA, shaB);
  const landing = { mainTipSha, sameTree, mergesBySquash: () => mergesBySquash(deps) };
  const candidates = releaseCandidateStack(deps.store.list(), task);
  const releaseInProgress = candidates.some(isReleasing);
  const index = candidates.findIndex((candidate) => candidate.id === task.id);
  if (index === -1 && task.restack === null) {
    return { stack: { ...STANDALONE_STACK, releaseInProgress, now: deps.now }, parentHeadSha: null };
  }
  if (index <= 0) {
    return {
      stack: {
        position: index === 0 ? "bottom" : "standalone",
        desiredBase: await defaultBranch(),
        parentSettled: true,
        releaseInProgress,
        ...landing,
        now: deps.now,
      },
      parentHeadSha: null,
    };
  }
  const parent = candidates[index - 1];
  const parentState = settled.get(parent.id) ?? null;
  return {
    stack: {
      position: "stacked",
      desiredBase: sourceBranchOf(parent),
      parentSettled: parentState !== null,
      releaseInProgress,
      ...landing,
      now: deps.now,
    },
    parentHeadSha: parentState?.headSha ?? null,
  };
}

function recordVerification(
  deps: SchedulerDeps,
  task: Task,
  reviewRequest: RepoReviewRequest,
  parentHeadSha: string | null,
): void {
  const candidate = task.releaseCandidate;
  if (candidate === null) return;
  const { verified } = candidate;
  if (verified?.headSha === reviewRequest.headSha && verified.parentHeadSha === parentHeadSha) return;
  candidate.verified = { headSha: reviewRequest.headSha, parentHeadSha };
  saveTask(deps, task);
}

function repoKey(repo: RepoRef): string {
  return `${repo.repoSource}:${repo.repoFullName}`;
}

const LANDING_STEPS: ReadonlyArray<TaskDecision["kind"]> = [
  "retarget",
  "forge_restack",
  "mark_reviewed",
  "record_approval",
  "pin_approval",
];

async function landNextMember(
  deps: SchedulerDeps,
  forge: Forge,
  task: Task,
  defaultBranch: () => Promise<string>,
): Promise<RepoReviewRequest | null> {
  const fetchState = () => forge.getReviewRequest(task.repoFullName, sourceReviewRequestId(task));
  const decideNow = async (reviewRequest: RepoReviewRequest) => {
    const { stack } = await stackContextFor(deps, forge, task, new Map(), defaultBranch);
    return decide(task, reviewRequest, diffHashFetcher(forge, task), stack);
  };
  const taken = new Set<TaskDecision["kind"]>();
  for (;;) {
    const reviewRequest = await fetchState();
    const decision = await decideNow(reviewRequest);
    if (decision.kind === "merge") return reviewRequest;
    if (!LANDING_STEPS.includes(decision.kind) || taken.has(decision.kind)) return null;
    taken.add(decision.kind);
    await executeDecision(deps, forge, task, decision, reviewRequest);
  }
}

async function releaseChain(
  deps: SchedulerDeps,
  forge: Forge,
  bottom: Task,
  bottomReviewRequest: RepoReviewRequest,
  defaultBranch: () => Promise<string>,
): Promise<void> {
  let task = bottom;
  let reviewRequest = bottomReviewRequest;
  try {
    for (;;) {
      await mergeReviewRequest(deps, forge, task, reviewRequest);
      const next = releaseCandidateStack(deps.store.list(), bottom)[0];
      if (!next || !isReleasing(next) || next.releaseCandidate!.landing === null) return;
      if (!canMergeNow(next)) return;
      task = next;
      const landed = await landNextMember(deps, forge, task, defaultBranch);
      if (landed === null) return;
      reviewRequest = landed;
    }
  } catch (err) {
    await recordTaskError(deps, task, err);
  }
}

async function advanceRelease(
  deps: SchedulerDeps,
  forge: Forge,
  repo: RepoRef,
  pass: RepoPass,
  defaultBranch: () => Promise<string>,
): Promise<void> {
  const stack = releaseCandidateStack(deps.store.list(), repo);
  if (stack.length === 0) return;
  if (!stack.some(isReleasing)) startReleaseIfReady(deps, stack, pass);
  const bottom = stack[0];
  const reviewRequest = pass.mergeReady.get(bottom.id);
  if (!isReleasing(bottom) || !canMergeNow(bottom) || !reviewRequest) return;
  await releaseChain(deps, forge, bottom, reviewRequest, defaultBranch);
}

async function relaunchPerpetualPrompt(
  deps: SchedulerDeps,
  prompt: QuickPrompt,
  { openReviewRequests, configNames }: TickLookups,
): Promise<void> {
  if (findUnfinishedInstance(deps.store, prompt.id)) return;

  if (prompt.reviewRequestIds.length > 0) {
    const openIds = new Set((await openReviewRequests(prompt)).map((item) => item.id));
    const stillOpen = prompt.reviewRequestIds.filter((id) => openIds.has(id));
    if (stillOpen.length > 0) {
      if (stillOpen.length !== prompt.reviewRequestIds.length) {
        updateQuickPrompt(deps, prompt.id, { reviewRequestIds: stillOpen });
      }
      return;
    }
  }

  const names = await configNames();
  const current = deps.quickPrompts.get(prompt.id);
  if (!current?.perpetual || findUnfinishedInstance(deps.store, prompt.id)) return;
  if (current.configByStep === null) {
    throw new Error("Perpetual quick-prompt has no stored configuration");
  }
  const missingConfig = findMissingConfig(current.configByStep, names);
  if (missingConfig !== null) {
    throw new Error(`${missingConfig}; choose another configuration for this quick-prompt`);
  }

  const now = deps.now();
  const task = makeNewTask(
    current.repoFullName,
    current.repoSource,
    current.configByStep,
    { sourceText: current.text, quickPromptId: current.id },
    now,
  );
  saveTask(deps, task);
  updateQuickPrompt(deps, prompt.id, { reviewRequestIds: [], lastLaunchedAt: now.toISOString(), error: null });
}

function createTickLookups(deps: SchedulerDeps, snapshots: Map<string, RepoReviewRequest[]>): TickLookups {
  let names: Set<string> | null = null;
  return {
    openReviewRequests: async (repo) => {
      const key = repoKey(repo);
      const cached = snapshots.get(key);
      if (cached) return cached;
      const snapshot = await deps.getForge(repo.repoSource).listReviewRequests(repo.repoFullName);
      snapshots.set(key, snapshot);
      return snapshot;
    },
    configNames: async () => {
      names ??= new Set((await deps.loadConfigurations()).configurations.map((c) => c.name));
      return names;
    },
  };
}

async function relaunchPerpetualPrompts(deps: SchedulerDeps, lookups: TickLookups): Promise<void> {
  for (const prompt of deps.quickPrompts.listAll().filter((candidate) => candidate.perpetual)) {
    try {
      await relaunchPerpetualPrompt(deps, prompt, lookups);
      if (deps.quickPrompts.get(prompt.id)?.error) updateQuickPrompt(deps, prompt.id, { error: null });
    } catch (err) {
      const message = err instanceof Error ? err.message : String(err);
      console.error(`Quick-prompt ${prompt.id}: could not relaunch:`, err);
      if (prompt.error !== message) updateQuickPrompt(deps, prompt.id, { error: message });
    }
  }
}

export async function runTaskSchedulerTick(deps: SchedulerDeps): Promise<void> {
  await reconcileTaskContainers(deps);

  const liveTasks = deps.store.list().filter(isSchedulable);

  const toEvaluate: Task[] = [];
  for (const task of liveTasks) {
    if (!task.activeContainerId) {
      toEvaluate.push(task);
      continue;
    }

    let outcome: "settle" | "evaluate";
    try {
      outcome = await evaluateActiveAgent(deps, task);
    } catch (err) {
      await recordTaskError(deps, task, err);
      outcome = "settle";
    }
    if (outcome === "evaluate" && isSchedulable(task)) {
      toEvaluate.push(task);
    }
  }

  const checkingClosure = toEvaluate.filter((t) => t.phase === "checking_closure");
  const toDecide = toEvaluate.filter((t) => t.phase !== "checking_closure");

  for (const task of checkingClosure) {
    try {
      await checkWorkItemClosure(deps, deps.getForge(task.repoSource), task);
    } catch (err) {
      await recordTaskError(deps, task, err);
    }
  }

  for (const task of toDecide.filter((t) => !t.reviewRequest)) {
    try {
      const forge = deps.getForge(task.repoSource);
      if (!task.workItem && task.createdIssueUrl) {
        await adoptCreatedIssue(deps, forge, task, task.createdIssueUrl);
        if (!isSchedulable(task)) continue;
      }
      const decision = await decide(task, null, diffHashFetcher(forge, task));
      await executeDecision(deps, forge, task, decision, null);
    } catch (err) {
      await recordTaskError(deps, task, err);
    }
  }

  const groups = new Map<string, Task[]>();
  for (const task of toDecide.filter((t) => t.reviewRequest)) {
    const key = repoKey(task);
    const group = groups.get(key);
    if (group) {
      group.push(task);
    } else {
      groups.set(key, [task]);
    }
  }

  const snapshots = new Map<string, RepoReviewRequest[]>();
  for (const [key, group] of groups) {
    const { repoSource, repoFullName } = group[0];
    const forge = deps.getForge(repoSource);

    let snapshot: RepoReviewRequest[];
    try {
      snapshot = await forge.listReviewRequests(repoFullName);
    } catch (err) {
      recordReleaseStates(deps, group[0], new Map());
      for (const task of group) {
        await recordTaskError(deps, task, err);
      }
      continue;
    }
    snapshots.set(key, snapshot);

    let defaultBranchPromise: Promise<string> | null = null;
    const defaultBranch = () => (defaultBranchPromise ??= forge.getDefaultBranch(repoFullName));
    const settled = new Map<string, SettledCandidate>();
    const pass: RepoPass = { mergeReady: new Map(), releaseStates: new Map() };
    abortBrokenRelease(deps, group[0]);

    for (const task of inStackOrder(deps, group)) {
      try {
        let reviewRequest: RepoReviewRequest | null = null;
        if (task.reviewRequest) {
          const linkedId = task.reviewRequest.id;
          reviewRequest =
            snapshot.find((item) => item.id === linkedId) ??
            (await forge.getReviewRequest(repoFullName, linkedId));
        }
        if (!isSchedulable(task)) continue;
        if (reviewRequest) {
          adoptRebasedHead(deps, task, reviewRequest);
          settleForgeRebase(deps, task, reviewRequest);
        }
        const { stack, parentHeadSha } = await stackContextFor(deps, forge, task, settled, defaultBranch);
        const decision = await decide(task, reviewRequest, diffHashFetcher(forge, task), stack);
        if (reviewRequest && !restackNeedsAgent(task) && reachedApprovalStage(decision)) {
          settled.set(task.id, { headSha: reviewRequest.headSha });
          if (stack.parentSettled) recordVerification(deps, task, reviewRequest, parentHeadSha);
        }
        await executeDecision(deps, forge, task, decision, reviewRequest);
        if (reviewRequest && decision.kind === "merge" && stack.parentSettled && (!restackNeedsAgent(task) || isReleasing(task))) {
          pass.mergeReady.set(task.id, reviewRequest);
        }
        pass.releaseStates.set(task.id, evaluatedReleaseState(deps, task, decision, stack, pass));
      } catch (err) {
        await recordTaskError(deps, task, err);
      }
    }

    recordReleaseStates(deps, group[0], pass.releaseStates);
    await advanceRelease(deps, forge, group[0], pass, defaultBranch);
  }

  const lookups = createTickLookups(deps, snapshots);
  await relaunchPerpetualPrompts(deps, lookups);
  await checkWatchedRepos(deps, lookups);
}
