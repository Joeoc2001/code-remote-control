import type { ContainerCodeStatus } from "@crc/container-metadata-types";
import { mentionedWorkItems } from "../forge/mentions.js";
import type { RepoReviewRequest, Task, WatchedRepo } from "../types.js";
import { findMissingConfig, makeNewTask } from "./new-task.js";
import { captureProvisionalLink, isSameRepo, referencesReviewRequest } from "./review-request-link.js";
import type { SchedulerDeps, TickLookups } from "./scheduler.js";
import type { WatchedRepoPatch } from "./watched-repo-store.js";

export const WATCH_SETTLE_MS = 90_000;

interface LiveAgent {
  task: Task;
  codeStatus: ContainerCodeStatus | null;
}

function updateWatchedRepo(deps: SchedulerDeps, id: string, patch: WatchedRepoPatch): void {
  const updated = deps.watchedRepos.update(id, patch);
  if (updated) deps.broadcastWatchedRepoUpdated(updated);
}

function tasksInRepo(deps: SchedulerDeps, watch: WatchedRepo): Task[] {
  return deps.store.list().filter((task) => isSameRepo(task, watch));
}

function mayStillOpenReviewRequest(task: Task): boolean {
  return task.phase !== "merged" && (task.reviewRequest === null || task.activeStep === "implement");
}

function mentionsWorkItemOf(candidate: RepoReviewRequest, task: Task): boolean {
  return task.workItem !== null && mentionedWorkItems(candidate, [task.workItem]).length > 0;
}

function hasProvisionalLink(task: Task, candidate: RepoReviewRequest): boolean {
  return (
    task.activeStep === "implement" &&
    task.reviewRequest?.id === candidate.id &&
    !mentionsWorkItemOf(candidate, task)
  );
}

function isHandled(candidate: RepoReviewRequest, tasks: Task[]): boolean {
  return (
    candidate.fromFork ||
    tasks.some((task) => referencesReviewRequest(task, candidate.id) && !hasProvisionalLink(task, candidate))
  );
}

function mayBelongToTask(candidate: RepoReviewRequest, tasks: Task[]): boolean {
  return tasks.some(
    (task) =>
      referencesReviewRequest(task, candidate.id) ||
      (mayStillOpenReviewRequest(task) && (task.phase === "spawning" || mentionsWorkItemOf(candidate, task))),
  );
}

async function inspectLiveAgents(deps: SchedulerDeps, watch: WatchedRepo): Promise<LiveAgent[]> {
  const agents: LiveAgent[] = [];
  for (const task of tasksInRepo(deps, watch).filter(mayStillOpenReviewRequest)) {
    if (task.activeContainerId === null) continue;
    const container = await deps.getContainer(task.activeContainerId);
    if (container?.status === "restarting") {
      agents.push({ task, codeStatus: null });
      continue;
    }
    if (container?.status !== "running") continue;
    try {
      agents.push({ task, codeStatus: await deps.fetchCodeStatus(container.name) });
    } catch (err) {
      console.error(`Watched repo ${watch.id}: could not tell which PR/MR task ${task.id}'s agent holds, waiting:`, err);
      agents.push({ task, codeStatus: null });
    }
  }
  return agents;
}

function captureAgentLink(deps: SchedulerDeps, { task, codeStatus }: LiveAgent): void {
  if (codeStatus === null || task.activeStep !== "implement" || deps.store.get(task.id) !== task) return;
  if (!captureProvisionalLink(deps, task, codeStatus)) return;
  deps.store.save(task);
  deps.broadcastTaskUpdated(task);
}

function mayBelongToAgent(candidate: RepoReviewRequest, { codeStatus }: LiveAgent): boolean {
  return (
    codeStatus === null ||
    codeStatus.reviewRequest?.id === candidate.id ||
    codeStatus.branch === candidate.sourceBranch
  );
}

function recordOpenReviewRequests(deps: SchedulerDeps, watch: WatchedRepo, open: RepoReviewRequest[]): RepoReviewRequest[] {
  const now = deps.now();
  const tasks = tasksInRepo(deps, watch);
  const seen = new Set(watch.seenReviewRequestIds);
  const handledIds = new Set(
    open.filter((candidate) => seen.has(candidate.id) || isHandled(candidate, tasks)).map(({ id }) => id),
  );
  const pending = open.filter(({ id }) => !handledIds.has(id));
  const pendingSince = Object.fromEntries(
    pending.map(({ id }) => [id, watch.pendingSince[id] ?? now.toISOString()]),
  );
  updateWatchedRepo(deps, watch.id, {
    seenReviewRequestIds: [...handledIds],
    pendingSince,
    lastCheckedAt: now.toISOString(),
  });
  return pending.filter(({ id }) => now.getTime() - Date.parse(pendingSince[id]) >= WATCH_SETTLE_MS);
}

function spawnWatchedTask(deps: SchedulerDeps, watch: WatchedRepo, candidate: RepoReviewRequest): void {
  const { id, url, sourceBranch } = candidate;
  const task = makeNewTask(
    watch.repoFullName,
    watch.repoSource,
    watch.configByStep,
    { reviewRequest: { id, url, sourceBranch }, watchedRepoId: watch.id },
    deps.now(),
  );
  deps.store.save(task);
  deps.broadcastTaskUpdated(task);
  const { [id]: _handled, ...pendingSince } = watch.pendingSince;
  updateWatchedRepo(deps, watch.id, {
    seenReviewRequestIds: [...watch.seenReviewRequestIds, id],
    pendingSince,
  });
}

function activeWatch(deps: SchedulerDeps, id: string): WatchedRepo | null {
  const watch = deps.watchedRepos.get(id);
  return watch === null || watch.paused ? null : watch;
}

async function checkWatchedRepo(deps: SchedulerDeps, id: string, lookups: TickLookups): Promise<void> {
  const watched = activeWatch(deps, id);
  if (!watched) return;
  const open = await lookups.openReviewRequests(watched);
  const watch = activeWatch(deps, id);
  if (!watch) return;

  const settled = recordOpenReviewRequests(deps, watch, open);
  if (settled.length === 0) return;

  const agents = await inspectLiveAgents(deps, watch);
  agents.forEach((agent) => captureAgentLink(deps, agent));
  const unclaimed = settled.filter((candidate) => !agents.some((agent) => mayBelongToAgent(candidate, agent)));
  if (unclaimed.length === 0) return;

  const configNames = await lookups.configNames();
  for (const candidate of unclaimed) {
    const current = activeWatch(deps, id);
    if (!current) return;
    if (mayBelongToTask(candidate, tasksInRepo(deps, current))) continue;
    const missingConfig = findMissingConfig(current.configByStep, configNames);
    if (missingConfig !== null) {
      throw new Error(`${missingConfig}; choose another configuration for this watched repository`);
    }
    spawnWatchedTask(deps, current, candidate);
  }
}

export async function checkWatchedRepos(deps: SchedulerDeps, lookups: TickLookups): Promise<void> {
  for (const { id } of deps.watchedRepos.list()) {
    try {
      await checkWatchedRepo(deps, id, lookups);
      if (activeWatch(deps, id)?.error) updateWatchedRepo(deps, id, { error: null });
    } catch (err) {
      const message = err instanceof Error ? err.message : String(err);
      console.error(`Watched repo ${id}: check failed:`, err);
      if (deps.watchedRepos.get(id)?.error !== message) updateWatchedRepo(deps, id, { error: message });
    }
  }
}
