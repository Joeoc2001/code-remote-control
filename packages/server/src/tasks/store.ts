import { mkdirSync, readFileSync, renameSync, rmSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import type { ClosureNotice, ReleaseCandidate, ReleaseCandidateLanding, ReleaseState, Task, TaskApproval, TaskAttempt, TaskForgeRebase, TaskRestack } from "../types.js";

function isMissingFileError(err: unknown): boolean {
  return (err as NodeJS.ErrnoException).code === "ENOENT";
}

type StoredAttempt = Omit<TaskAttempt, "pokeCount" | "lastPokedAt" | "resumedAt" | "isMaterial" | "closureNotice"> &
  Partial<Pick<TaskAttempt, "pokeCount" | "lastPokedAt" | "resumedAt" | "isMaterial" | "closureNotice">>;

type StoredLanding = Omit<ReleaseCandidateLanding, "refusedHeadSha"> &
  Partial<Pick<ReleaseCandidateLanding, "refusedHeadSha">>;

type StoredReleaseCandidate = Omit<ReleaseCandidate, "releasing" | "state" | "landing"> &
  Partial<Pick<ReleaseCandidate, "releasing" | "state">> & { landing: StoredLanding | null };

type StoredRestack = Omit<TaskRestack, "agentRequired"> & Partial<Pick<TaskRestack, "agentRequired">>;

type StoredTask = Omit<Task, "completedStages" | "stageStartedAt" | "mergedAt" | "quickPromptId" | "watchedRepoId" | "approval" | "approvalCancelledAt" | "releaseCandidate" | "restack" | "forgeRebase" | "attempts"> &
  Partial<Pick<Task, "completedStages" | "stageStartedAt" | "mergedAt" | "quickPromptId" | "watchedRepoId" | "approval" | "approvalCancelledAt" | "forgeRebase">> & {
    attempts: StoredAttempt[];
    restack?: StoredRestack | null;
    releaseCandidate?: StoredReleaseCandidate | null;
  };

function migrateAttempt(stored: StoredAttempt): TaskAttempt {
  return {
    ...stored,
    pokeCount: stored.pokeCount ?? 0,
    lastPokedAt: stored.lastPokedAt ?? null,
    resumedAt: stored.resumedAt ?? null,
    isMaterial: stored.isMaterial ?? null,
    closureNotice: stored.closureNotice ?? null,
  };
}

function hasValidPokeFields(attempt: TaskAttempt): boolean {
  return (
    Number.isInteger(attempt.pokeCount) &&
    attempt.pokeCount >= 0 &&
    (attempt.lastPokedAt === null || typeof attempt.lastPokedAt === "string") &&
    (attempt.resumedAt === null || typeof attempt.resumedAt === "string")
  );
}

function isNullableString(value: unknown): boolean {
  return value === null || typeof value === "string";
}

function isValidClosureNotice(notice: ClosureNotice | null): boolean {
  if (notice === null) return true;
  return typeof notice === "object" && typeof notice.closesWorkItem === "boolean" && typeof notice.sentAt === "string";
}

function isValidApproval(approval: TaskApproval | null): boolean {
  if (approval === null) return true;
  return (
    typeof approval === "object" &&
    typeof approval.approvedAt === "string" &&
    typeof approval.headSha === "string" &&
    isNullableString(approval.diffHash) &&
    isNullableString(approval.carriesTo) &&
    isNullableString(approval.rebasingFrom)
  );
}

const RELEASE_STATES: readonly ReleaseState[] = ["pending", "releasable", "awaiting_approval", "blocked"];

function isValidReleaseCandidate(candidate: ReleaseCandidate | null): boolean {
  if (candidate === null) return true;
  if (typeof candidate !== "object") return false;
  const { verified, landing, releasing } = candidate;
  return (
    typeof candidate.enteredAt === "string" &&
    RELEASE_STATES.includes(candidate.state) &&
    (releasing === null || (typeof releasing === "object" && typeof releasing.startedAt === "string")) &&
    (verified === null || (typeof verified.headSha === "string" && isNullableString(verified.parentHeadSha))) &&
    (landing === null ||
      (typeof landing.mainSha === "string" &&
        typeof landing.headSha === "string" &&
        isNullableString(landing.refusedHeadSha)))
  );
}

function isValidRestack(restack: TaskRestack | null): boolean {
  if (restack === null) return true;
  return (
    typeof restack === "object" &&
    typeof restack.requestedAt === "string" &&
    typeof restack.agentRequired === "boolean" &&
    Array.isArray(restack.excludeBranches) &&
    restack.excludeBranches.every((branch) => typeof branch === "string")
  );
}

function isValidForgeRebase(forgeRebase: TaskForgeRebase | null): boolean {
  if (forgeRebase === null) return true;
  return (
    typeof forgeRebase === "object" &&
    typeof forgeRebase.headSha === "string" &&
    typeof forgeRebase.requestedAt === "string"
  );
}

function migrateLanding(stored: StoredLanding | null): ReleaseCandidateLanding | null {
  if (stored === null || typeof stored !== "object") return stored;
  return { ...stored, refusedHeadSha: stored.refusedHeadSha === undefined ? null : stored.refusedHeadSha };
}

function migrateRestack(stored: StoredRestack | null | undefined): TaskRestack | null {
  if (stored === null || stored === undefined || typeof stored !== "object") return stored ?? null;
  return { ...stored, agentRequired: stored.agentRequired === undefined ? true : stored.agentRequired };
}

function migrateReleaseCandidate(stored: StoredReleaseCandidate | null | undefined): ReleaseCandidate | null {
  if (stored === null || stored === undefined) return null;
  return {
    ...stored,
    state: stored.state === undefined ? "pending" : stored.state,
    landing: migrateLanding(stored.landing),
    releasing: stored.releasing ?? null,
  };
}

function migrateTask(stored: StoredTask, tasksPath: string): Task {
  const task: Task = {
    ...stored,
    attempts: stored.attempts.map(migrateAttempt),
    completedStages: stored.completedStages ?? [],
    stageStartedAt: stored.stageStartedAt ?? stored.createdAt,
    mergedAt: stored.mergedAt ?? null,
    quickPromptId: stored.quickPromptId ?? null,
    watchedRepoId: stored.watchedRepoId ?? null,
    approval: stored.approval ?? null,
    approvalCancelledAt: stored.approvalCancelledAt ?? null,
    releaseCandidate: migrateReleaseCandidate(stored.releaseCandidate),
    restack: migrateRestack(stored.restack),
    forgeRebase: stored.forgeRebase ?? null,
  };
  if (
    !Array.isArray(task.completedStages) ||
    typeof task.stageStartedAt !== "string" ||
    (task.mergedAt !== null && typeof task.mergedAt !== "string")
  ) {
    throw new Error(`Task store file ${tasksPath} is malformed: task ${task.id} has invalid stage fields`);
  }
  if (!task.attempts.every(hasValidPokeFields)) {
    throw new Error(`Task store file ${tasksPath} is malformed: task ${task.id} has an attempt with invalid poke fields`);
  }
  if (!task.attempts.every((attempt) => attempt.isMaterial === null || typeof attempt.isMaterial === "boolean")) {
    throw new Error(`Task store file ${tasksPath} is malformed: task ${task.id} has an attempt with an invalid isMaterial`);
  }
  if (!task.attempts.every((attempt) => isValidClosureNotice(attempt.closureNotice))) {
    throw new Error(`Task store file ${tasksPath} is malformed: task ${task.id} has an attempt with an invalid closureNotice`);
  }
  if (!isNullableString(task.approvalCancelledAt)) {
    throw new Error(`Task store file ${tasksPath} is malformed: task ${task.id} has an invalid approvalCancelledAt`);
  }
  if (!isValidApproval(task.approval)) {
    throw new Error(`Task store file ${tasksPath} is malformed: task ${task.id} has an invalid approval`);
  }
  if (!isValidReleaseCandidate(task.releaseCandidate)) {
    throw new Error(`Task store file ${tasksPath} is malformed: task ${task.id} has an invalid releaseCandidate`);
  }
  if (!isValidRestack(task.restack)) {
    throw new Error(`Task store file ${tasksPath} is malformed: task ${task.id} has an invalid restack`);
  }
  if (!isValidForgeRebase(task.forgeRebase)) {
    throw new Error(`Task store file ${tasksPath} is malformed: task ${task.id} has an invalid forgeRebase`);
  }
  if (task.quickPromptId !== null && typeof task.quickPromptId !== "string") {
    throw new Error(`Task store file ${tasksPath} is malformed: task ${task.id} has an invalid quickPromptId`);
  }
  if (!isNullableString(task.watchedRepoId)) {
    throw new Error(`Task store file ${tasksPath} is malformed: task ${task.id} has an invalid watchedRepoId`);
  }
  return task;
}

export class TaskStore {
  private readonly tasksById = new Map<string, Task>();
  private readonly tasksPath: string;
  private readonly logsDir: string;

  constructor(stateDir: string) {
    this.tasksPath = join(stateDir, "tasks.json");
    this.logsDir = join(stateDir, "task-logs");
    mkdirSync(this.logsDir, { recursive: true });

    let raw: string | null = null;
    try {
      raw = readFileSync(this.tasksPath, "utf-8");
    } catch (err) {
      if (!isMissingFileError(err)) throw err;
    }

    if (raw !== null) {
      const parsed: unknown = JSON.parse(raw);
      if (!Array.isArray(parsed)) {
        throw new Error(`Task store file ${this.tasksPath} is malformed: expected a JSON array`);
      }
      for (const stored of parsed as StoredTask[]) {
        this.tasksById.set(stored.id, migrateTask(stored, this.tasksPath));
      }
    }
  }

  list(): Task[] {
    return [...this.tasksById.values()];
  }

  get(id: string): Task | null {
    return this.tasksById.get(id) ?? null;
  }

  save(task: Task): void {
    task.updatedAt = new Date().toISOString();
    this.tasksById.set(task.id, task);
    this.persist();
  }

  remove(id: string): void {
    if (!this.tasksById.delete(id)) return;
    this.persist();
    rmSync(join(this.logsDir, id), { recursive: true, force: true });
  }

  writeAttemptLog(taskId: string, attemptIndex: number, content: string): void {
    const dir = join(this.logsDir, taskId);
    mkdirSync(dir, { recursive: true });
    writeFileSync(join(dir, `${attemptIndex}.log`), content, "utf-8");
  }

  readAttemptLog(taskId: string, attemptIndex: number): string | null {
    try {
      return readFileSync(join(this.logsDir, taskId, `${attemptIndex}.log`), "utf-8");
    } catch (err) {
      if (isMissingFileError(err)) return null;
      throw err;
    }
  }

  private persist(): void {
    const stagingPath = `${this.tasksPath}.${process.pid}.tmp`;
    writeFileSync(stagingPath, `${JSON.stringify(this.list(), null, 2)}\n`, "utf-8");
    renameSync(stagingPath, this.tasksPath);
  }
}
