import { z } from "zod";

export const gitConfigSchema = z.object({
  email: z.string(),
  username: z.string(),
});

const dockerDeviceSchema = z.object({
  path_on_host: z.string().min(1),
  path_in_container: z.string().min(1).optional(),
  cgroup_permissions: z.string().optional(),
});

const cdiDeviceNameSchema = z
  .string()
  .regex(/^[^/=\s]+\/[^/=\s]+=[^/=\s]+$/, "CDI device names must be fully qualified, e.g. nvidia.com/gpu=all");

const dockerUlimitSchema = z.object({
  name: z.string().min(1),
  soft: z.number().int(),
  hard: z.number().int(),
});

const dockerRestartPolicySchema = z.object({
  name: z.string().min(1),
  maximum_retry_count: z.number().int().min(0).optional(),
});

const dockerMountSchema = z
  .object({
    type: z.enum(["bind", "volume", "tmpfs"]),
    source: z.string().min(1).optional(),
    target: z.string().min(1),
    read_only: z.boolean().optional(),
    consistency: z.enum(["default", "consistent", "cached", "delegated"]).optional(),
    bind_options: z
      .object({
        propagation: z.enum(["private", "rprivate", "shared", "rshared", "slave", "rslave"]),
      })
      .optional(),
    volume_options: z
      .object({
        no_copy: z.boolean().optional(),
        labels: z.record(z.string(), z.string()).optional(),
        driver_config: z
          .object({
            name: z.string().min(1),
            options: z.record(z.string(), z.string()).optional(),
          })
          .optional(),
      })
      .optional(),
    tmpfs_options: z
      .object({
        size_bytes: z.number().int().positive().optional(),
        mode: z.number().int().positive().max(0o7777).optional(),
      })
      .optional(),
  })
  .superRefine((mount, ctx) => {
    if (mount.type === "bind" && mount.source === undefined) {
      ctx.addIssue({ code: "custom", path: ["source"], message: "docker.mounts: a bind mount requires a source" });
    }
    if (mount.type === "tmpfs" && mount.source !== undefined) {
      ctx.addIssue({ code: "custom", path: ["source"], message: "docker.mounts: a tmpfs mount must not have a source" });
    }
    const typedOptions = [
      ["bind_options", "bind"],
      ["volume_options", "volume"],
      ["tmpfs_options", "tmpfs"],
    ] as const;
    for (const [key, type] of typedOptions) {
      if (mount[key] !== undefined && mount.type !== type) {
        ctx.addIssue({
          code: "custom",
          path: [key],
          message: `docker.mounts: ${key} is only allowed on a ${type} mount, not a ${mount.type} mount`,
        });
      }
    }
  });

export const dockerConfigSchema = z.strictObject({
  auto_remove: z
    .literal(false, {
      error:
        "docker.auto_remove must not be enabled: it deletes the container on exit, which discards the workspace and the agent transcripts needed to resume the session after a restart",
    })
    .optional(),
  network_mode: z.string().min(1).optional(),
  networks: z.array(z.string().min(1)).optional(),
  network_aliases: z.array(z.string().min(1)).optional(),
  binds: z.array(z.string().min(1)).optional(),
  mounts: z.array(dockerMountSchema).optional(),
  tmpfs: z.record(z.string(), z.string()).optional(),
  shm_size: z.number().int().positive().optional(),
  memory: z.number().int().positive().optional(),
  memory_swap: z.number().int().optional(),
  nano_cpus: z.number().int().positive().optional(),
  cpu_shares: z.number().int().positive().optional(),
  cpuset_cpus: z.string().min(1).optional(),
  cap_add: z.array(z.string().min(1)).optional(),
  cap_drop: z.array(z.string().min(1)).optional(),
  security_opt: z.array(z.string().min(1)).optional(),
  privileged: z.boolean().optional(),
  readonly_rootfs: z.boolean().optional(),
  extra_hosts: z.array(z.string().min(1)).optional(),
  dns: z.array(z.string().min(1)).optional(),
  dns_search: z.array(z.string().min(1)).optional(),
  devices: z.array(dockerDeviceSchema).optional(),
  device_cgroup_rules: z.array(z.string().min(1)).optional(),
  cdi_devices: z.array(cdiDeviceNameSchema).min(1).optional(),
  runtime: z.string().min(1).optional(),
  restart_policy: dockerRestartPolicySchema.optional(),
  ulimits: z.array(dockerUlimitSchema).optional(),
});

export const claudeOauthSchema = z.object({
  accessToken: z.string().min(1),
  refreshToken: z.string().min(1).optional(),
  expiresAt: z.number().int().optional(),
  scopes: z.array(z.string().min(1)).optional(),
  subscriptionType: z.string().min(1).optional(),
});

export const agentKindSchema = z.enum(["claude", "antigravity"]);

export const geminiOauthSchema = z.looseObject({
  auth_method: z.string().min(1),
  token: z.looseObject({
    refresh_token: z.string().min(1),
  }),
});

export const geminiAuthSchema = z
  .object({
    api_key: z.string().min(1).optional(),
    oauth: geminiOauthSchema.optional(),
  })
  .refine((gemini) => (gemini.api_key === undefined) !== (gemini.oauth === undefined), {
    message: "a gemini block must set exactly one of api_key or oauth",
  });

const configDefaultsSchema = z.object({
  agent: agentKindSchema.optional(),
  oauth: claudeOauthSchema.optional(),
  claude: z.record(z.string(), z.unknown()).optional(),
  gemini: geminiAuthSchema.optional(),
  antigravity: z.record(z.string(), z.unknown()).optional(),
  env: z.record(z.string(), z.string()).optional(),
  docker: dockerConfigSchema.optional(),
});

export const environmentConfigSchema = configDefaultsSchema.extend({
  name: z.string().min(1),
});

export const mergeMethodSchema = z.enum(["merge", "squash", "rebase"]);

export const configFileSchema = configDefaultsSchema.extend({
  git: gitConfigSchema,
  gitlab_url: z.string().optional(),
  merge_method: mergeMethodSchema.optional(),
  configurations: z.array(environmentConfigSchema),
}).strict();

export type GitConfig = z.infer<typeof gitConfigSchema>;
export type MergeMethod = z.infer<typeof mergeMethodSchema>;
export type DockerConfig = z.infer<typeof dockerConfigSchema>;
export type ClaudeOauth = z.infer<typeof claudeOauthSchema>;
export type AgentKind = z.infer<typeof agentKindSchema>;
export type GeminiOauth = z.infer<typeof geminiOauthSchema>;
export type GeminiAuth = z.infer<typeof geminiAuthSchema>;
export type ResolvedGeminiAuth = { api_key: string } | { oauth: GeminiOauth };
export type ConfigDefaults = z.infer<typeof configDefaultsSchema>;
export type EnvironmentConfig = z.infer<typeof environmentConfigSchema>;
export type ConfigFile = z.infer<typeof configFileSchema>;

export const DEFAULT_AGENT_KIND: AgentKind = "claude";

export const AGENT_DISPLAY_NAMES: Record<AgentKind, string> = {
  claude: "Claude Code",
  antigravity: "Antigravity",
};

interface ResolvedConfigBase {
  name: string;
  env?: Record<string, string>;
  docker?: DockerConfig;
}

export type ResolvedClaudeConfig = ResolvedConfigBase & {
  agent: "claude";
  oauth: ClaudeOauth;
  claude?: Record<string, unknown>;
};

export type ResolvedAntigravityConfig = ResolvedConfigBase & {
  agent: "antigravity";
  gemini: ResolvedGeminiAuth;
  antigravity?: Record<string, unknown>;
};

export type ResolvedEnvironmentConfig = ResolvedClaudeConfig | ResolvedAntigravityConfig;
export type ResolvedConfigFile = Omit<ConfigFile, "configurations"> & {
  configurations: ResolvedEnvironmentConfig[];
};

function mergeBlock<T extends object>(defaults: T | undefined, override: T | undefined): T | undefined {
  if (!defaults) return override;
  if (!override) return defaults;
  return { ...defaults, ...override };
}

function resolveGeminiAuth(configName: string, gemini: GeminiAuth | undefined): ResolvedGeminiAuth {
  if (!gemini) {
    throw new Error(
      `Configuration '${configName}' uses the antigravity agent but has no gemini block and no top-level gemini default is set`,
    );
  }
  if (gemini.api_key !== undefined && gemini.oauth !== undefined) {
    throw new Error(
      `Configuration '${configName}' ends up with both gemini.api_key and gemini.oauth once the top-level gemini default is merged in; set exactly one of them`,
    );
  }
  if (gemini.oauth !== undefined) return { oauth: gemini.oauth };
  if (gemini.api_key !== undefined) return { api_key: gemini.api_key };
  throw new Error(`Configuration '${configName}' has a gemini block with neither api_key nor oauth`);
}

export function resolveEnvironmentConfig(
  defaults: ConfigDefaults,
  config: EnvironmentConfig,
): ResolvedEnvironmentConfig {
  const base = {
    name: config.name,
    env: mergeBlock(defaults.env, config.env),
    docker: mergeBlock(defaults.docker, config.docker),
  };
  const agent = config.agent ?? defaults.agent ?? DEFAULT_AGENT_KIND;

  if (agent === "antigravity") {
    const gemini = resolveGeminiAuth(config.name, mergeBlock(defaults.gemini, config.gemini));
    return { ...base, agent, gemini, antigravity: mergeBlock(defaults.antigravity, config.antigravity) };
  }

  const oauth = mergeBlock(defaults.oauth, config.oauth);
  if (!oauth) {
    throw new Error(
      `Configuration '${config.name}' uses the claude agent but has no oauth block and no top-level oauth default is set`,
    );
  }
  return { ...base, agent, oauth, claude: mergeBlock(defaults.claude, config.claude) };
}

export function resolveConfigFile(file: ConfigFile): ResolvedConfigFile {
  return {
    ...file,
    configurations: file.configurations.map((config) =>
      resolveEnvironmentConfig(file, config),
    ),
  };
}

export interface ContainerHealth {
  container: "running" | "stopped" | "error";
  agent: "healthy" | "unhealthy" | "unknown";
  gpu: "healthy" | "unhealthy" | "unknown" | "none";
}

export interface ManagedContainer {
  id: string;
  name: string;
  configName: string;
  agent: AgentKind;
  repoName: string;
  status: string;
  health: ContainerHealth;
  createdAt: string;
}

export interface CreateContainerRequest {
  configName: string;
  repoFullName: string;
}

export interface ConfigSummary {
  name: string;
  agent: AgentKind;
}

export interface ConfigSummaryFile {
  configurations: ConfigSummary[];
}

export interface GitHubRepo {
  fullName: string;
  description: string | null;
  private: boolean;
  defaultBranch: string;
}

export interface GitLabRepo {
  fullName: string;
  description: string | null;
  private: boolean;
  defaultBranch: string;
}

export type RepoSource = "github" | "gitlab";

export interface CreateContainerRequestV2 {
  configName: string;
  repoFullName: string;
  repoSource: RepoSource;
  initialPrompt?: string;
}

export interface CreateContainersRequest {
  configName: string;
  repoFullName: string;
  repoSource: RepoSource;
  prompts: string[];
}

export interface CreateContainersResponse {
  containers: ManagedContainer[];
  errors: Array<{ prompt: string; error: string }>;
}

export interface RepoWorkItem {
  id: string;
  reference: string;
  title: string;
  url: string;
  body: string | null;
  kind: "issue" | "work_item";
}

export type ReviewRequestState = "open" | "merged" | "closed";

export type ReviewRequestCiState = "none" | "pending" | "running" | "success" | "failed";

export interface RepoReviewRequest {
  id: string;
  reference: string;
  title: string;
  url: string;
  body: string | null;
  kind: "pull_request" | "merge_request";
  state: ReviewRequestState;
  sourceBranch: string;
  targetBranch: string;
  fromFork: boolean;
  headSha: string;
  ciState: ReviewRequestCiState;
  hasConflicts: boolean;
  needsRebase: boolean;
  mergeStateKnown: boolean;
  rebaseInProgress: boolean;
  rebaseError: string | null;
  humanApprovedAt: string | null;
  hasUnresolvedComments: boolean;
  hasPlaceholderComment: boolean;
}

export const TASK_STEPS = ["create_issue", "implement", "fix_ci", "rebase", "review", "address_comments"] as const;

export type TaskStep = (typeof TASK_STEPS)[number];

export type TaskPhase =
  | "spawning"
  | "agent_running"
  | "waiting_ci"
  | "rebasing"
  | "waiting_approval"
  | "waiting_release"
  | "merging"
  | "checking_closure"
  | "merged"
  | "failed"
  | "paused";

export interface FinishedObservation {
  headSha: string;
  observedAt: string;
}

export interface ClosureNotice {
  closesWorkItem: boolean;
  sentAt: string;
}

export interface TaskAttempt {
  step: TaskStep;
  containerId: string | null;
  headShaBefore: string | null;
  diffHashBefore: string | null;
  startedAt: string;
  finishedAt: string | null;
  finishedObservation: FinishedObservation | null;
  error: string | null;
  pokeCount: number;
  lastPokedAt: string | null;
  resumedAt: string | null;
  isMaterial: boolean | null;
  closureNotice: ClosureNotice | null;
}

export interface TaskApproval {
  approvedAt: string;
  headSha: string;
  diffHash: string | null;
  carriesTo: string | null;
  rebasingFrom: string | null;
}

export interface ReleaseCandidateVerification {
  headSha: string;
  parentHeadSha: string | null;
}

export interface ReleaseCandidateLanding {
  mainSha: string;
  headSha: string;
  refusedHeadSha: string | null;
}

export interface ReleaseCandidateReleasing {
  startedAt: string;
}

export type ReleaseState = "pending" | "releasable" | "awaiting_approval" | "blocked";

export type MemberReleaseState = ReleaseState | "failed" | "paused";

export interface ReleaseCandidate {
  enteredAt: string;
  state: ReleaseState;
  verified: ReleaseCandidateVerification | null;
  landing: ReleaseCandidateLanding | null;
  releasing: ReleaseCandidateReleasing | null;
}

export interface TaskRestack {
  excludeBranches: string[];
  requestedAt: string;
  agentRequired: boolean;
}

export interface TaskForgeRebase {
  headSha: string;
  requestedAt: string;
}

export interface TaskReviewRequestRef {
  id: string;
  url: string;
  sourceBranch: string;
}

export interface TaskStage {
  reviewRequest: TaskReviewRequestRef;
  startedAt: string;
  mergedAt: string;
  firstAttemptIndex: number;
  attemptCount: number;
}

export function currentStageFirstAttemptIndex(task: Pick<Task, "completedStages">): number {
  const last = task.completedStages[task.completedStages.length - 1];
  return last ? last.firstAttemptIndex + last.attemptCount : 0;
}

export interface Task {
  id: string;
  repoFullName: string;
  repoSource: RepoSource;
  workItem: RepoWorkItem | null;
  sourceText: string | null;
  quickPromptId: string | null;
  watchedRepoId: string | null;
  createdIssueUrl: string | null;
  configByStep: Record<TaskStep, string>;
  phase: TaskPhase;
  reviewRequest: TaskReviewRequestRef | null;
  lastReviewedSha: string | null;
  lastReviewedDiffHash: string | null;
  approval: TaskApproval | null;
  approvalCancelledAt: string | null;
  releaseCandidate: ReleaseCandidate | null;
  restack: TaskRestack | null;
  forgeRebase: TaskForgeRebase | null;
  activeContainerId: string | null;
  activeStep: TaskStep | null;
  attemptsByStep: Record<TaskStep, number>;
  attempts: TaskAttempt[];
  completedStages: TaskStage[];
  stageStartedAt: string;
  mergedAt: string | null;
  consecutiveErrors: number;
  error: string | null;
  createdAt: string;
  updatedAt: string;
}

export interface CreateTasksRequest {
  repoFullName: string;
  repoSource: RepoSource;
  workItemIds: string[];
  templateId?: string;
  configName?: string;
  configByStep?: Partial<Record<TaskStep, string>>;
}

export interface CreateTaskFromTextRequest {
  repoFullName: string;
  repoSource: RepoSource;
  text: string;
  templateId?: string;
  configName?: string;
  configByStep?: Partial<Record<TaskStep, string>>;
}

export interface CreateTaskFromReviewRequestRequest {
  repoFullName: string;
  repoSource: RepoSource;
  reviewRequestId: string;
  workItemId: string;
  templateId?: string;
  configName?: string;
  configByStep?: Partial<Record<TaskStep, string>>;
}

export interface ConfigTemplate {
  id: string;
  name: string;
  configByStep: Record<TaskStep, string>;
  builtIn: boolean;
}

export interface SaveConfigTemplateRequest {
  name: string;
  configByStep: Record<TaskStep, string>;
}

export interface AttachableReviewRequest {
  reviewRequest: RepoReviewRequest;
  workItems: RepoWorkItem[];
  unusableReason: string | null;
}

export interface QuickPrompt {
  id: string;
  repoSource: RepoSource;
  repoFullName: string;
  text: string;
  createdAt: string;
  perpetual: boolean;
  configByStep: Record<TaskStep, string> | null;
  reviewRequestIds: string[];
  lastLaunchedAt: string | null;
  error: string | null;
}

export interface UpdateQuickPromptRequest {
  perpetual?: boolean;
  templateId?: string;
  configName?: string;
  configByStep?: Partial<Record<TaskStep, string>>;
}

export interface LaunchQuickPromptRequest {
  templateId?: string;
  configName?: string;
  configByStep?: Partial<Record<TaskStep, string>>;
}

export interface CreateQuickPromptRequest {
  repoFullName: string;
  repoSource: RepoSource;
  text: string;
}

export interface WatchedRepo {
  id: string;
  repoSource: RepoSource;
  repoFullName: string;
  createdAt: string;
  configByStep: Record<TaskStep, string>;
  paused: boolean;
  seenReviewRequestIds: string[];
  pendingSince: Record<string, string>;
  lastCheckedAt: string | null;
  error: string | null;
}

export interface CreateWatchedRepoRequest {
  repoFullName: string;
  repoSource: RepoSource;
  templateId?: string;
  configName?: string;
  configByStep?: Partial<Record<TaskStep, string>>;
}

export interface UpdateWatchedRepoRequest {
  paused?: boolean;
  templateId?: string;
  configName?: string;
  configByStep?: Partial<Record<TaskStep, string>>;
}

export interface CreateTasksResponse {
  tasks: Task[];
  errors: Array<{ workItemId: string; error: string }>;
}

export interface UpdateTaskRequest {
  phase?: "paused" | "resume";
  discardContainer?: boolean;
  configByStep?: Partial<Record<TaskStep, string>>;
  approval?: "revoke";
  releaseCandidate?: "remove";
}

export interface ReleaseNowRequest {
  repoSource: RepoSource;
  repoFullName: string;
}

type StackableTask = Pick<Task, "id" | "repoSource" | "repoFullName" | "releaseCandidate" | "createdAt">;

export function releaseCandidateStack<T extends StackableTask>(
  tasks: T[],
  repo: Pick<Task, "repoSource" | "repoFullName">,
): T[] {
  return tasks
    .filter(
      (task) =>
        task.releaseCandidate !== null &&
        task.repoSource === repo.repoSource &&
        task.repoFullName === repo.repoFullName,
    )
    .sort(
      (a, b) =>
        a.releaseCandidate!.enteredAt.localeCompare(b.releaseCandidate!.enteredAt) ||
        a.createdAt.localeCompare(b.createdAt) ||
        a.id.localeCompare(b.id),
    );
}

export const RELEASE_COOLDOWN_MS = 15 * 60 * 1000;

export function releaseCooldownEndsAt(approval: Pick<TaskApproval, "approvedAt">): number {
  return Date.parse(approval.approvedAt) + RELEASE_COOLDOWN_MS;
}

type ReleaseMember = Pick<Task, "id" | "phase" | "approval" | "activeContainerId" | "releaseCandidate">;

const SETTLED_RELEASE_PHASES: readonly TaskPhase[] = ["waiting_approval", "waiting_release", "merging"];

export function releaseStateOf(task: Omit<ReleaseMember, "id">): MemberReleaseState {
  if (task.releaseCandidate === null) {
    throw new Error("Only a release candidate has a release state");
  }
  if (task.phase === "failed" || task.phase === "paused") return task.phase;
  if (task.activeContainerId !== null || !SETTLED_RELEASE_PHASES.includes(task.phase)) return "pending";
  const { state } = task.releaseCandidate;
  if (state === "releasable" && task.approval === null) return "awaiting_approval";
  if (state === "awaiting_approval" && task.approval !== null) return "pending";
  return state;
}

function isMarkedReleasing(task: Pick<Task, "releaseCandidate">): boolean {
  return (task.releaseCandidate?.releasing ?? null) !== null;
}

function leadingWhile<T>(items: T[], matches: (item: T) => boolean): T[] {
  const end = items.findIndex((item) => !matches(item));
  return end === -1 ? [...items] : items.slice(0, end);
}

export function releaseSlice<T extends Omit<ReleaseMember, "id">>(stack: T[]): T[] {
  if (stack.some(isMarkedReleasing)) return leadingWhile(stack, isMarkedReleasing);
  return leadingWhile(stack, (task) => releaseStateOf(task) === "releasable");
}

export function isPoolTerminal(stack: Array<Omit<ReleaseMember, "id">>): boolean {
  return stack.every((task) => releaseStateOf(task) !== "pending");
}

export type ReleaseChainStatus =
  | { kind: "releasing"; sliceSize: number }
  | { kind: "nothing_releasable" }
  | { kind: "waiting_for_terminal"; sliceSize: number; taskIds: string[] }
  | { kind: "cooling_down"; sliceSize: number; readyAt: string }
  | { kind: "ready"; sliceSize: number };

export function releaseChainStatus(stack: ReleaseMember[], now: Date): ReleaseChainStatus | null {
  if (stack.length === 0) return null;
  const slice = releaseSlice(stack);
  const sliceSize = slice.length;
  if (stack.some(isMarkedReleasing)) return { kind: "releasing", sliceSize };
  if (sliceSize === 0) return { kind: "nothing_releasable" };
  const pending = stack.filter((task) => releaseStateOf(task) === "pending");
  if (pending.length > 0) return { kind: "waiting_for_terminal", sliceSize, taskIds: pending.map((task) => task.id) };
  const readyAt = Math.max(...slice.map((task) => releaseCooldownEndsAt(task.approval!)));
  return now.getTime() < readyAt
    ? { kind: "cooling_down", sliceSize, readyAt: new Date(readyAt).toISOString() }
    : { kind: "ready", sliceSize };
}

export interface AppEvents {
  "container-updated": ManagedContainer;
  "container-removed": { id: string };
  "task-updated": Task;
  "task-removed": { id: string };
  "quick-prompt-updated": QuickPrompt;
  "quick-prompt-removed": { id: string };
  "watched-repo-updated": WatchedRepo;
  "watched-repo-removed": { id: string };
}

export interface TerminalSize {
  cols: number;
  rows: number;
}

export type ServerToClientEvents = {
  [Type in keyof AppEvents]: (payload: AppEvents[Type]) => void;
} & {
  "terminal-output": (streamId: number, data: ArrayBuffer | Uint8Array<ArrayBuffer>, received: () => void) => void;
  "terminal-closed": (streamId: number, reason: string) => void;
  "log-lines": (streamId: number, lines: string[], received: () => void) => void;
  "log-ended": (streamId: number) => void;
};

export interface ClientToServerEvents {
  "terminal-open": (streamId: number, containerId: string, size: TerminalSize, ack: (error: string | null) => void) => void;
  "terminal-input": (streamId: number, data: string) => void;
  "terminal-resize": (streamId: number, size: TerminalSize) => void;
  "terminal-close": (streamId: number) => void;
  "logs-open": (streamId: number, containerId: string, ack: (error: string | null) => void) => void;
  "logs-close": (streamId: number) => void;
}
