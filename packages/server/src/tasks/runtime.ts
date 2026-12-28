import type { ContainerCodeStatus, InstanceStatus } from "@crc/container-metadata-types";
import { emitEvent } from "../app-events.js";
import { CRC_STATE_DIR, loadConfigurations } from "../config.js";
import {
  broadcastRemoval,
  createContainer,
  findManagedContainer,
  getContainerLogTail,
  listTaskContainers,
  pokeAgent,
  removeContainer,
  CONTAINER_METADATA_INTERNAL_PORT,
} from "../docker.js";
import { getForge } from "../forge/index.js";
import type { QuickPrompt, Task, WatchedRepo } from "../types.js";
import { ConfigTemplateStore } from "./config-template-store.js";
import { QuickPromptStore } from "./quick-prompt-store.js";
import { TaskStore } from "./store.js";
import type { SchedulerDeps } from "./scheduler.js";
import { WatchedRepoStore } from "./watched-repo-store.js";

export const taskStore = new TaskStore(CRC_STATE_DIR);
export const quickPromptStore = new QuickPromptStore(CRC_STATE_DIR);
export const watchedRepoStore = new WatchedRepoStore(CRC_STATE_DIR);
export const configTemplateStore = new ConfigTemplateStore(CRC_STATE_DIR);

export function broadcastTaskUpdated(task: Task): void {
  emitEvent("task-updated", task);
}

export function broadcastTaskRemoved(id: string): void {
  emitEvent("task-removed", { id });
}

export function broadcastQuickPromptUpdated(prompt: QuickPrompt): void {
  emitEvent("quick-prompt-updated", prompt);
}

export function broadcastQuickPromptRemoved(id: string): void {
  emitEvent("quick-prompt-removed", { id });
}

export function broadcastWatchedRepoUpdated(watch: WatchedRepo): void {
  emitEvent("watched-repo-updated", watch);
}

export function broadcastWatchedRepoRemoved(id: string): void {
  emitEvent("watched-repo-removed", { id });
}

async function fetchContainerMetadata<T>(containerName: string, path: string): Promise<T> {
  const response = await fetch(`http://${containerName}:${CONTAINER_METADATA_INTERNAL_PORT}${path}`, {
    signal: AbortSignal.timeout(3000),
  });
  if (!response.ok) {
    throw new Error(`Container metadata server returned ${response.status} for ${path}`);
  }
  return (await response.json()) as T;
}

export const schedulerDeps: SchedulerDeps = {
  store: taskStore,
  quickPrompts: quickPromptStore,
  watchedRepos: watchedRepoStore,
  getForge,
  loadConfigurations,
  getContainer: findManagedContainer,
  createContainer,
  listTaskContainers,
  removeContainer: async (id) => {
    await removeContainer(id);
    broadcastRemoval(id);
  },
  getContainerLogTail,
  fetchInstanceStatus: (containerName) =>
    fetchContainerMetadata<InstanceStatus>(containerName, "/api/instance-status"),
  fetchCodeStatus: (containerName) =>
    fetchContainerMetadata<ContainerCodeStatus>(containerName, "/api/code-status"),
  pokeAgent,
  broadcastTaskUpdated,
  broadcastQuickPromptUpdated,
  broadcastWatchedRepoUpdated,
  now: () => new Date(),
};
