import { releaseCandidateStack } from "../types";
import type { Task, TaskPhase } from "../types";

const PHASE_PRIORITY: Partial<Record<TaskPhase, number>> = {
  failed: 0,
  waiting_approval: 1,
};
const DEFAULT_PRIORITY = 2;

function priority(task: Task): number {
  return PHASE_PRIORITY[task.phase] ?? DEFAULT_PRIORITY;
}

export function sortTasks(tasks: Task[]): Task[] {
  return [...tasks].sort((a, b) => priority(a) - priority(b) || b.createdAt.localeCompare(a.createdAt));
}

export interface TaskRepo {
  key: string;
  repoSource: Task["repoSource"];
  repoFullName: string;
}

export function taskRepoKey(repo: Pick<Task, "repoSource" | "repoFullName">): string {
  return `${repo.repoSource}:${repo.repoFullName}`;
}

export function taskRepos(tasks: Task[]): TaskRepo[] {
  const repos = new Map<string, TaskRepo>();
  for (const { repoSource, repoFullName } of tasks) {
    const key = taskRepoKey({ repoSource, repoFullName });
    repos.set(key, { key, repoSource, repoFullName });
  }
  return [...repos.values()].sort((a, b) => a.key.localeCompare(b.key));
}

export function releasePositions(tasks: Task[]): Map<string, number> {
  const positions = new Map<string, number>();
  for (const repo of taskRepos(tasks)) {
    releaseCandidateStack(tasks, repo).forEach((task, index) => positions.set(task.id, index + 1));
  }
  return positions;
}

export interface ArrangedTasks {
  releaseCandidates: Task[];
  others: Task[];
}

export function arrangeTasks(tasks: Task[], repo: TaskRepo | null): ArrangedTasks {
  if (repo === null) {
    return { releaseCandidates: [], others: sortTasks(tasks) };
  }
  const inRepo = tasks.filter((task) => taskRepoKey(task) === repo.key);
  return {
    releaseCandidates: releaseCandidateStack(inRepo, repo),
    others: sortTasks(inRepo.filter((task) => task.releaseCandidate === null)),
  };
}
