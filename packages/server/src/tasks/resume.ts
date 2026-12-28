import type { Task, TaskPhase, TaskStep } from "../types.js";
import { hasUncorroboratedLink, unlinkReviewRequest, type LinkDeps } from "./review-request-link.js";
import type { SchedulerDeps } from "./scheduler.js";

export type ResumeDeps = LinkDeps & Pick<SchedulerDeps, "removeContainer">;

export const DISCARDED_CONTAINER_ERROR = "Agent container discarded on resume";

export function phaseAfterMerge(task: Pick<Task, "workItem">): TaskPhase {
  return task.workItem === null ? "merged" : "checking_closure";
}

export async function resumeTask(deps: ResumeDeps, task: Task, discardContainer: boolean): Promise<void> {
  if (task.phase !== "failed" && task.phase !== "paused") {
    throw new Error(`Cannot resume task ${task.id} in phase '${task.phase}'`);
  }

  if (task.activeContainerId) {
    const attempt = task.attempts[task.attempts.length - 1];
    if (!attempt || attempt.containerId !== task.activeContainerId) {
      throw new Error(`Task ${task.id} has an active container but no matching attempt record`);
    }
    if (discardContainer) {
      const { activeContainerId, phase } = task;
      const uncorroborated = await hasUncorroboratedLink(deps, task, attempt);
      if (deps.store.get(task.id) !== task || task.activeContainerId !== activeContainerId || task.phase !== phase) {
        throw new Error(`Task ${task.id} changed while its agent container was being discarded`);
      }
      await deps.removeContainer(activeContainerId);
      if (uncorroborated) unlinkReviewRequest(deps, task);
      attempt.finishedAt = deps.now().toISOString();
      attempt.error = attempt.error ?? DISCARDED_CONTAINER_ERROR;
      task.activeContainerId = null;
      task.activeStep = null;
    } else {
      attempt.error = null;
      attempt.resumedAt = deps.now().toISOString();
    }
  } else if (discardContainer) {
    throw new Error(`Task ${task.id} has no agent container to discard`);
  }

  if (task.phase === "failed") {
    task.attemptsByStep = Object.fromEntries(
      Object.keys(task.attemptsByStep).map((step) => [step, 0]),
    ) as Record<TaskStep, number>;
    task.error = null;
    task.consecutiveErrors = 0;
  }
  if (task.activeContainerId) {
    task.phase = "agent_running";
  } else {
    task.phase = task.mergedAt !== null ? phaseAfterMerge(task) : "spawning";
  }
}
