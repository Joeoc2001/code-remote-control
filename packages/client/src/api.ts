import type {
  AttachableReviewRequest,
  ManagedContainer,
  ConfigSummary,
  ConfigTemplate,
  CreateQuickPromptRequest,
  CreateTaskFromReviewRequestRequest,
  CreateTaskFromTextRequest,
  CreateTasksRequest,
  CreateTasksResponse,
  GitHubRepo,
  GitLabRepo,
  RepoSource,
  CreateContainersResponse,
  RepoReviewRequest,
  RepoWorkItem,
  ContainerCodeStatus,
  InstanceStatus,
  LaunchQuickPromptRequest,
  QuickPrompt,
  ReleaseNowRequest,
  SaveConfigTemplateRequest,
  Task,
  UpdateQuickPromptRequest,
  UpdateTaskRequest,
} from "./types";
import { createConnectionIndicator } from "./connectionIndicator";
import { openEventStream, type ProbeResult } from "./eventStream";
import { claimReload } from "./reloadGuard";
import { createSharedEventStream } from "./sharedEventStream";
import { createTelemetry, flushWhenLeaving, type Telemetry, type TelemetryDetail } from "./telemetry";

const BASE = "/api";

export async function fetchContainers(): Promise<ManagedContainer[]> {
  const res = await fetch(`${BASE}/containers`);
  if (!res.ok) throw new Error("Failed to fetch containers");
  return res.json();
}

export async function createContainer(
  configName: string,
  repoFullName: string,
  repoSource: RepoSource = "github",
  initialPrompt?: string,
): Promise<ManagedContainer> {
  const res = await fetch(`${BASE}/containers`, {
    method: "POST",
    headers: { "Content-Type": "application/json" },
    body: JSON.stringify({ configName, repoFullName, repoSource, initialPrompt }),
  });
  if (!res.ok) throw new Error("Failed to create container");
  return res.json();
}

export async function createContainers(
  configName: string,
  repoFullName: string,
  repoSource: RepoSource,
  prompts: string[],
): Promise<CreateContainersResponse> {
  const res = await fetch(`${BASE}/containers/many`, {
    method: "POST",
    headers: { "Content-Type": "application/json" },
    body: JSON.stringify({ configName, repoFullName, repoSource, prompts }),
  });
  if (!res.ok && res.status !== 207) throw new Error("Failed to create containers");
  return res.json();
}

export async function deleteContainer(id: string): Promise<void> {
  const res = await fetch(`${BASE}/containers/${id}`, { method: "DELETE" });
  if (!res.ok) throw new Error("Failed to delete container");
}

async function assertBulkDeleteSucceeded(res: Response, what: string): Promise<void> {
  if (res.status === 204) return;
  if (res.status === 207) {
    const { errors } = (await res.json()) as { errors: Array<{ id: string; error: string }> };
    throw new Error(
      `Failed to delete ${errors.length} ${what}: ` + errors.map((e) => `${e.id}: ${e.error}`).join("; "),
    );
  }
  throw new Error(`Failed to delete ${what}`);
}

export async function deleteAllContainers(): Promise<void> {
  const res = await fetch(`${BASE}/containers`, { method: "DELETE" });
  await assertBulkDeleteSucceeded(res, "containers");
}

export async function deleteFinishedContainers(): Promise<void> {
  const res = await fetch(`${BASE}/containers?scope=finished`, { method: "DELETE" });
  await assertBulkDeleteSucceeded(res, "finished containers");
}

export async function fetchConfigs(): Promise<ConfigSummary[]> {
  const res = await fetch(`${BASE}/configs`);
  if (!res.ok) throw new Error("Failed to fetch configs");
  const data = await res.json();
  return data.configurations;
}

export async function fetchIframeDomain(): Promise<string | undefined> {
  const res = await fetch(`${BASE}/root-domain`);
  if (!res.ok) throw new Error("Failed to fetch iframe domain");
  const data: { rootDomain?: string } = await res.json();
  return data.rootDomain;
}

export async function fetchGitHubRepos(): Promise<GitHubRepo[]> {
  const res = await fetch(`${BASE}/github/repos`);
  if (!res.ok) throw new Error("Failed to fetch repos");
  const data = await res.json();
  return data.repos;
}

export async function fetchGitLabRepos(): Promise<{ repos: GitLabRepo[]; configured: boolean }> {
  const res = await fetch(`${BASE}/gitlab/repos`);
  if (!res.ok) throw new Error("Failed to fetch GitLab repos");
  return res.json();
}

export async function fetchRepoWorkItems(repoFullName: string, repoSource: RepoSource): Promise<RepoWorkItem[]> {
  const params = new URLSearchParams({ repoFullName, repoSource });
  const res = await fetch(`${BASE}/repo-work-items?${params.toString()}`);
  if (!res.ok) throw new Error("Failed to fetch repository work items");
  const data = await res.json();
  return data.items;
}

export async function fetchRepoReviewRequests(repoFullName: string, repoSource: RepoSource): Promise<RepoReviewRequest[]> {
  const params = new URLSearchParams({ repoFullName, repoSource });
  const res = await fetch(`${BASE}/repo-review-requests?${params.toString()}`);
  if (!res.ok) throw new Error("Failed to fetch repository review requests");
  const data = await res.json();
  return data.items;
}

export async function fetchBuildInfo(): Promise<{ buildId: string }> {
  const res = await fetch(`${BASE}/build-info`);
  if (!res.ok) throw new Error("Failed to fetch build info");
  return res.json();
}

export async function fetchContainerCodeStatus(id: string): Promise<ContainerCodeStatus> {
  const res = await fetch(`${BASE}/containers/${id}/code-status`);
  if (!res.ok) throw new Error("Failed to fetch container code status");
  return res.json();
}

export async function fetchContainerInstanceStatus(id: string): Promise<InstanceStatus> {
  const res = await fetch(`${BASE}/containers/${id}/instance-status`);
  if (!res.ok) throw new Error("Failed to fetch container instance status");
  return res.json();
}

export async function fetchTasks(): Promise<Task[]> {
  const res = await fetch(`${BASE}/tasks`);
  if (!res.ok) throw new Error("Failed to fetch tasks");
  return res.json();
}

export async function fetchTask(id: string): Promise<Task> {
  const res = await fetch(`${BASE}/tasks/${id}`);
  if (!res.ok) throw new Error("Failed to fetch task");
  return res.json();
}

export async function createTasks(request: CreateTasksRequest): Promise<CreateTasksResponse> {
  const res = await fetch(`${BASE}/tasks`, {
    method: "POST",
    headers: { "Content-Type": "application/json" },
    body: JSON.stringify(request),
  });
  if (!res.ok && res.status !== 207 && res.status !== 409) throw new Error(await errorMessage(res, "Failed to create tasks"));
  return res.json();
}

export async function createTaskFromText(request: CreateTaskFromTextRequest): Promise<Task> {
  const res = await fetch(`${BASE}/tasks/from-text`, {
    method: "POST",
    headers: { "Content-Type": "application/json" },
    body: JSON.stringify(request),
  });
  if (!res.ok) throw new Error(await errorMessage(res, "Failed to create task from text"));
  return res.json();
}

function repoQuery(repoFullName: string, repoSource: RepoSource): string {
  return new URLSearchParams({ repoFullName, repoSource }).toString();
}

export async function fetchAttachableReviewRequests(
  repoFullName: string,
  repoSource: RepoSource,
): Promise<AttachableReviewRequest[]> {
  const res = await fetch(`${BASE}/attachable-review-requests?${repoQuery(repoFullName, repoSource)}`);
  if (!res.ok) throw new Error(await errorMessage(res, "Failed to fetch attachable PRs/MRs"));
  const data = (await res.json()) as { items: AttachableReviewRequest[] };
  return data.items;
}

export async function createTaskFromReviewRequest(request: CreateTaskFromReviewRequestRequest): Promise<Task> {
  const res = await fetch(`${BASE}/tasks/from-review-request`, {
    method: "POST",
    headers: { "Content-Type": "application/json" },
    body: JSON.stringify(request),
  });
  if (!res.ok) throw new Error(await errorMessage(res, "Failed to attach task to PR/MR"));
  return res.json();
}

export async function fetchQuickPrompts(repoFullName: string, repoSource: RepoSource): Promise<QuickPrompt[]> {
  const res = await fetch(`${BASE}/quick-prompts?${repoQuery(repoFullName, repoSource)}`);
  if (!res.ok) throw new Error("Failed to fetch quick-prompts");
  return res.json();
}

export async function createQuickPrompt(request: CreateQuickPromptRequest): Promise<QuickPrompt> {
  const res = await fetch(`${BASE}/quick-prompts`, {
    method: "POST",
    headers: { "Content-Type": "application/json" },
    body: JSON.stringify(request),
  });
  if (res.status === 409) throw new Error(((await res.json()) as { error: string }).error);
  if (!res.ok) throw new Error("Failed to save quick-prompt");
  return res.json();
}

export async function fetchAllQuickPrompts(): Promise<QuickPrompt[]> {
  const res = await fetch(`${BASE}/quick-prompts`);
  if (!res.ok) throw new Error("Failed to fetch quick-prompts");
  return res.json();
}

async function errorMessage(res: Response, fallback: string): Promise<string> {
  try {
    return ((await res.json()) as { error?: string }).error ?? fallback;
  } catch {
    return fallback;
  }
}

export async function fetchConfigTemplates(): Promise<ConfigTemplate[]> {
  const res = await fetch(`${BASE}/config-templates`);
  if (!res.ok) throw new Error(await errorMessage(res, "Failed to fetch configuration templates"));
  return res.json();
}

export async function createConfigTemplate(request: SaveConfigTemplateRequest): Promise<ConfigTemplate> {
  const res = await fetch(`${BASE}/config-templates`, {
    method: "POST",
    headers: { "Content-Type": "application/json" },
    body: JSON.stringify(request),
  });
  if (!res.ok) throw new Error(await errorMessage(res, "Failed to create configuration template"));
  return res.json();
}

export async function updateConfigTemplate(id: string, request: SaveConfigTemplateRequest): Promise<ConfigTemplate> {
  const res = await fetch(`${BASE}/config-templates/${encodeURIComponent(id)}`, {
    method: "PUT",
    headers: { "Content-Type": "application/json" },
    body: JSON.stringify(request),
  });
  if (!res.ok) throw new Error(await errorMessage(res, "Failed to update configuration template"));
  return res.json();
}

export async function deleteConfigTemplate(id: string): Promise<void> {
  const res = await fetch(`${BASE}/config-templates/${encodeURIComponent(id)}`, { method: "DELETE" });
  if (!res.ok) throw new Error(await errorMessage(res, "Failed to delete configuration template"));
}

export async function updateQuickPrompt(id: string, patch: UpdateQuickPromptRequest): Promise<QuickPrompt> {
  const res = await fetch(`${BASE}/quick-prompts/${encodeURIComponent(id)}`, {
    method: "PATCH",
    headers: { "Content-Type": "application/json" },
    body: JSON.stringify(patch),
  });
  if (!res.ok) throw new Error(await errorMessage(res, "Failed to update quick-prompt"));
  return res.json();
}

export async function launchQuickPrompt(id: string, request: LaunchQuickPromptRequest): Promise<Task> {
  const res = await fetch(`${BASE}/quick-prompts/${encodeURIComponent(id)}/tasks`, {
    method: "POST",
    headers: { "Content-Type": "application/json" },
    body: JSON.stringify(request),
  });
  if (!res.ok) throw new Error(await errorMessage(res, "Failed to launch quick-prompt"));
  return res.json();
}

export async function deleteQuickPrompt(id: string): Promise<void> {
  const res = await fetch(`${BASE}/quick-prompts/${encodeURIComponent(id)}`, { method: "DELETE" });
  if (!res.ok) throw new Error("Failed to remove quick-prompt");
}

export async function updateTask(id: string, patch: UpdateTaskRequest): Promise<Task> {
  const res = await fetch(`${BASE}/tasks/${id}`, {
    method: "PATCH",
    headers: { "Content-Type": "application/json" },
    body: JSON.stringify(patch),
  });
  if (!res.ok) throw new Error("Failed to update task");
  return res.json();
}

export async function releaseCandidatesNow(request: ReleaseNowRequest): Promise<Task[]> {
  const res = await fetch(`${BASE}/release-candidates/release`, {
    method: "POST",
    headers: { "Content-Type": "application/json" },
    body: JSON.stringify(request),
  });
  if (!res.ok) {
    const data = await res.json().catch(() => ({}));
    throw new Error(data.error || "Failed to start the release");
  }
  return res.json();
}

export async function deleteTask(id: string): Promise<void> {
  const res = await fetch(`${BASE}/tasks/${id}`, { method: "DELETE" });
  if (!res.ok) throw new Error("Failed to delete task");
}

export async function deleteMergedTasks(): Promise<void> {
  const res = await fetch(`${BASE}/tasks?phase=merged`, { method: "DELETE" });
  await assertBulkDeleteSucceeded(res, "merged tasks");
}

export async function fetchTaskAttemptLog(id: string, attemptIndex: number): Promise<string> {
  const res = await fetch(`${BASE}/tasks/${id}/attempts/${attemptIndex}/log`);
  if (!res.ok) throw new Error("Failed to fetch attempt log");
  const data: { log: string } = await res.json();
  return data.log;
}

export interface EventHandlers {
  onContainerUpdated?: (container: ManagedContainer) => void;
  onContainerRemoved?: (id: string) => void;
  onTaskUpdated?: (task: Task) => void;
  onTaskRemoved?: (id: string) => void;
  onQuickPromptUpdated?: (prompt: QuickPrompt) => void;
  onQuickPromptRemoved?: (id: string) => void;
  onReconnect?: () => void;
  onConnectionError?: (connected: boolean) => void;
}

const TELEMETRY_REQUEST_TIMEOUT_MS = 10000;
const PROBE_TIMEOUT_MS = 5000;

const TELEMETRY_SESSION_ID = `${Date.now().toString(36)}-${Math.random().toString(36).slice(2, 10)}`;

let telemetry: Telemetry | null = null;

function startTelemetry(): Telemetry {
  const started = createTelemetry({
    sessionId: TELEMETRY_SESSION_ID,
    userAgent: navigator.userAgent,
    now: () => Date.now(),
    context: () => ({ path: location.pathname, visibility: document.visibilityState, online: navigator.onLine }),
    send: async (batch) => {
      const res = await fetch(`${BASE}/client-telemetry`, {
        method: "POST",
        headers: { "Content-Type": "application/json" },
        body: JSON.stringify(batch),
        keepalive: true,
        signal: AbortSignal.timeout(TELEMETRY_REQUEST_TIMEOUT_MS),
      });
      if (!res.ok) throw new Error(`HTTP ${res.status}`);
    },
  });
  flushWhenLeaving(started, window, document);
  return started;
}

export function recordTelemetry(type: string, detail: TelemetryDetail): void {
  telemetry ??= startTelemetry();
  telemetry.record(type, detail);
}

export function recordPageLoad(): void {
  const [navigation] = performance.getEntriesByType("navigation") as PerformanceNavigationTiming[];
  recordTelemetry("page-load", {
    navigationType: navigation?.type ?? null,
    hasReferrer: document.referrer !== "",
    standalone: navigator.standalone ?? null,
  });
}

async function probeServer(): Promise<ProbeResult> {
  const startedAt = Date.now();
  try {
    const res = await fetch(`${BASE}/ping`, { cache: "no-store", signal: AbortSignal.timeout(PROBE_TIMEOUT_MS) });
    return { ok: res.status === 204, status: res.status, durationMs: Date.now() - startedAt, error: null };
  } catch (err) {
    return {
      ok: false,
      status: null,
      durationMs: Date.now() - startedAt,
      error: err instanceof Error ? `${err.name}: ${err.message}` : String(err),
    };
  }
}

function reloadPage(): boolean {
  if (!claimReload(sessionStorage, Date.now())) return false;
  location.reload();
  return true;
}

const EVENT_DISPATCHERS: Record<string, (handlers: EventHandlers, data: string) => void> = {
  "container-updated": (handlers, data) => handlers.onContainerUpdated?.(JSON.parse(data) as ManagedContainer),
  "container-removed": (handlers, data) => handlers.onContainerRemoved?.((JSON.parse(data) as { id: string }).id),
  "task-updated": (handlers, data) => handlers.onTaskUpdated?.(JSON.parse(data) as Task),
  "task-removed": (handlers, data) => handlers.onTaskRemoved?.((JSON.parse(data) as { id: string }).id),
  "quick-prompt-updated": (handlers, data) => handlers.onQuickPromptUpdated?.(JSON.parse(data) as QuickPrompt),
  "quick-prompt-removed": (handlers, data) => handlers.onQuickPromptRemoved?.((JSON.parse(data) as { id: string }).id),
};

const subscribeToSharedStream = createSharedEventStream((sink) => {
  const indicator = createConnectionIndicator(document, sink.onConnectionChange);
  const close = openEventStream(
    {
      createSource: (sourceId) => new EventSource(`${BASE}/events?${new URLSearchParams({ session: TELEMETRY_SESSION_ID, source: String(sourceId) })}`),
      window,
      document,
      now: () => Date.now(),
      log: recordTelemetry,
      probe: probeServer,
      reload: reloadPage,
    },
    Object.fromEntries(Object.keys(EVENT_DISPATCHERS).map((type) => [type, (data: string) => sink.onEvent(type, data)])),
    {
      onOpen: (reopened) => {
        indicator.up();
        if (reopened) sink.onReopen();
      },
      onError: indicator.down,
    },
  );
  return () => {
    close();
    indicator.stop();
  };
});

export function subscribeToEvents(handlers: EventHandlers): () => void {
  return subscribeToSharedStream({
    onEvent: (type, data) => EVENT_DISPATCHERS[type](handlers, data),
    onReopen: () => handlers.onReconnect?.(),
    onConnectionChange: (connected) => handlers.onConnectionError?.(connected),
  });
}
