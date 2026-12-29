export type AgentKind = "claude" | "antigravity";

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

export interface ConfigSummary {
  name: string;
  agent: AgentKind;
}

export type RepoSource = "github" | "gitlab";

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

export type ServerMessage =
  | { type: "welcome" }
  | { type: "heartbeat" }
  | { [Type in keyof AppEvents]: { type: "app"; event: Type; payload: AppEvents[Type] } }[keyof AppEvents]
  | { type: "terminal-opened"; streamId: number }
  | { type: "logs-opened"; streamId: number }
  | { type: "log-ended"; streamId: number }
  | { type: "terminal-output"; streamId: number; data: string }
  | { type: "terminal-closed"; streamId: number; reason: string }
  | { type: "stream-failed"; streamId: number; reason: string }
  | { type: "log-lines"; streamId: number; lines: string[] };

export type ClientMessage =
  | { type: "hello"; pageId: string; pageConnections: number; lastEnd: string | null; hungHandshakes: number; hiddenMs: number }
  | { type: "heartbeat" }
  | { type: "terminal-open"; streamId: number; containerId: string; size: TerminalSize }
  | { type: "terminal-input"; streamId: number; data: string }
  | { type: "terminal-resize"; streamId: number; size: TerminalSize }
  | { type: "logs-open"; streamId: number; containerId: string }
  | { type: "terminal-close" | "logs-close" | "received"; streamId: number };

export type InstanceState =
  | "working"
  | "waiting"
  | "awaiting-background"
  | "finished";

export type PendingTaskKind = "shell" | "monitor" | "agent" | "remote";

export interface PendingTask {
  id: string;
  kind: PendingTaskKind;
  label: string;
}

export interface InstanceStatus {
  state: InstanceState;
  pendingTasks?: PendingTask[];
  updatedAt: string | null;
  lastActivityAt: string | null;
}
