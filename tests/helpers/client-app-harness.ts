import { existsSync } from "node:fs";
import { join } from "node:path";
import { chromium, type Browser } from "playwright";
import { TASK_STEPS, type AppEvents, type ConfigSummary, type ConfigTemplate, type Task, type TaskStep } from "./protocol.ts";
import { repoRoot, startUiStub, type ConnectionRecord, type StreamSources, type UiStub } from "./ui-stub.ts";

const clientDist = process.env.CRC_CLIENT_DIST ?? join(repoRoot, "crates/client/dist");

const stubTask: Task = {
  id: "task-1",
  repoFullName: "example/repo",
  repoSource: "github",
  workItem: {
    id: "1",
    reference: "#1",
    title: "Example work item",
    url: "https://example.test/issues/1",
    body: null,
    kind: "issue",
  },
  sourceText: null,
  quickPromptId: null,
  watchedRepoId: null,
  createdIssueUrl: null,
  configByStep: {
    create_issue: "default",
    implement: "default",
    fix_ci: "default",
    rebase: "default",
    review: "default",
    address_comments: "default",
  },
  phase: "paused",
  reviewRequest: null,
  lastReviewedSha: null,
  lastReviewedDiffHash: null,
  approval: null,
  approvalCancelledAt: null,
  releaseCandidate: null,
  restack: null,
  forgeRebase: null,
  activeContainerId: null,
  activeStep: null,
  attemptsByStep: { create_issue: 0, implement: 1, fix_ci: 0, rebase: 0, review: 0, address_comments: 0 },
  attempts: [],
  completedStages: [],
  stageStartedAt: "2026-01-01T00:00:00.000Z",
  mergedAt: null,
  consecutiveErrors: 0,
  error: null,
  createdAt: "2026-01-01T00:00:00.000Z",
  updatedAt: "2026-01-01T00:00:00.000Z",
};

export function builtInTemplatesFor(configs: Array<Pick<ConfigSummary, "name">>): ConfigTemplate[] {
  return configs.map(({ name }) => ({
    id: `builtin:${name}`,
    name,
    configByStep: Object.fromEntries(TASK_STEPS.map((step) => [step, name])) as Record<TaskStep, string>,
    builtIn: true,
  }));
}

const apiStubs: Record<string, unknown> = {
  "/api/containers": [],
  "/api/tasks": [],
  "/api/quick-prompts": [],
  "/api/watched-repos": [],
  "/api/tasks/task-1": stubTask,
  "/api/configs": { configurations: [{ name: "default", agent: "claude" }] },
  "/api/config-templates": builtInTemplatesFor([{ name: "default" }]),
  "/api/build-info": { buildId: "0000000" },
  "/api/github/repos": { repos: [] },
  "/api/gitlab/repos": { repos: [], configured: false },
};

export interface ClientAppHarness {
  origin: string;
  browser: Browser;
  unstubbedRequests: string[];
  sendEvent: (event: string, data: unknown) => void;
  connections: () => ConnectionRecord[];
  setReachable: (reachable: boolean) => void;
  setAuthorized: UiStub["setAuthorized"];
  setRealtime: UiStub["setRealtime"];
  setHung: UiStub["setHung"];
  setFailing: UiStub["setFailing"];
  setMissing: UiStub["setMissing"];
  restartServer: () => Promise<void>;
  setStub: (path: string, response: unknown) => void;
  stop: () => Promise<void>;
}

export async function startClientApp(
  extraStubs: Record<string, unknown> = {},
  streams: Partial<StreamSources> = {},
): Promise<ClientAppHarness> {
  if (!existsSync(join(clientDist, "index.html"))) {
    throw new Error(`There is no client in ${clientDist}: run 'docker/client-build.sh build crates/client/dist' or set CRC_CLIENT_DIST`);
  }
  const extraConfigs = extraStubs["/api/configs"] as { configurations: ConfigSummary[] } | undefined;
  const stubs = {
    ...apiStubs,
    ...(extraConfigs ? { "/api/config-templates": builtInTemplatesFor(extraConfigs.configurations) } : {}),
    ...extraStubs,
  };
  const server = await startUiStub({ clientDist, streams });
  for (const [path, response] of Object.entries(stubs)) server.setStub(path, response);
  const browser = await chromium.launch();

  return {
    origin: server.origin,
    browser,
    unstubbedRequests: server.unstubbedRequests,
    sendEvent: (event, data) => {
      const count = (kind: ConnectionRecord["event"]) => server.connections.filter((record) => record.event === kind).length;
      if (count("connect") === count("disconnect")) throw new Error("no client is connected");
      server.sendEvent(event as keyof AppEvents, data as AppEvents[keyof AppEvents]);
    },
    connections: () => server.connections,
    setReachable: server.setReachable,
    setAuthorized: server.setAuthorized,
    setRealtime: server.setRealtime,
    setHung: server.setHung,
    setFailing: server.setFailing,
    setMissing: server.setMissing,
    restartServer: server.restart,
    setStub: server.setStub,
    stop: async () => {
      await browser.close();
      await server.stop();
    },
  };
}
