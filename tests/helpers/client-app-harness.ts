import { execFileSync } from "node:child_process";
import { once } from "node:events";
import { createServer, type Server } from "node:http";
import type { AddressInfo, Socket } from "node:net";
import { existsSync, mkdtempSync, readFileSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import { extname, join } from "node:path";
import { fileURLToPath } from "node:url";
import { chromium, type Browser } from "playwright";
import { TASK_STEPS, type AppEvents, type ConfigSummary, type ConfigTemplate, type Task, type TaskStep } from "@crc/shared";
import { emitEvent } from "../../packages/server/src/app-events.ts";
import { ConnectionLog, type ConnectionRecord } from "../../packages/server/src/connection-log.ts";
import { createRealtime, type Realtime, type RealtimeDeps } from "../../packages/server/src/realtime.ts";

const repoRoot = fileURLToPath(new URL("../..", import.meta.url));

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
  configByStep: {
    implement: "default",
    fix_ci: "default",
    rebase: "default",
    review: "default",
    address_comments: "default",
  },
  phase: "paused",
  reviewRequest: null,
  lastReviewedSha: null,
  activeContainerId: null,
  activeStep: null,
  attemptsByStep: { implement: 1, fix_ci: 0, rebase: 0, review: 0, address_comments: 0 },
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

const contentTypes: Record<string, string> = {
  ".html": "text/html; charset=utf-8",
  ".js": "text/javascript; charset=utf-8",
  ".css": "text/css; charset=utf-8",
  ".svg": "image/svg+xml",
  ".ico": "image/x-icon",
};

export interface ClientAppHarness {
  origin: string;
  browser: Browser;
  unstubbedRequests: string[];
  sendEvent: (event: string, data: unknown) => void;
  connections: () => ConnectionRecord[];
  setReachable: (reachable: boolean) => void;
  setAuthorized: (authorized: boolean) => void;
  restartServer: () => Promise<void>;
  setStub: (path: string, response: unknown) => void;
  stop: () => Promise<void>;
}

function buildClient(): string {
  const distDir = mkdtempSync(join(tmpdir(), "crc-client-dist-"));
  execFileSync("npm", ["run", "build", "-w", "packages/client", "--", "--outDir", distDir, "--emptyOutDir"], {
    cwd: repoRoot,
    stdio: "pipe",
  });
  return distDir;
}

function createStubServer(distDir: string, unstubbedRequests: string[], stubs: Record<string, unknown>): Server {
  return createServer((req, res) => {
    const url = new URL(req.url ?? "/", "http://localhost");
    const path = url.pathname;

    if (path.startsWith("/api/")) {
      const stub = stubs[path];
      if (stub === undefined) {
        unstubbedRequests.push(path);
        res.writeHead(500).end(`no stub for ${path}`);
        return;
      }
      res.writeHead(200, { "Content-Type": "application/json" }).end(JSON.stringify(stub));
      return;
    }

    const extension = extname(path) || ".html";
    const assetPath = extension === ".html" ? "index.html" : path;
    const assetFile = join(distDir, assetPath);
    if (!existsSync(assetFile)) {
      res.writeHead(404).end();
      return;
    }
    res
      .writeHead(200, { "Content-Type": contentTypes[extension] ?? "application/octet-stream" })
      .end(readFileSync(assetFile));
  });
}

export async function startClientApp(
  extraStubs: Record<string, unknown> = {},
  streams: Partial<Pick<RealtimeDeps, "attachTerminal" | "openLogLines">> = {},
): Promise<ClientAppHarness> {
  const distDir = buildClient();
  const unstubbedRequests: string[] = [];
  const extraConfigs = extraStubs["/api/configs"] as { configurations: ConfigSummary[] } | undefined;
  const stubs = {
    ...apiStubs,
    ...(extraConfigs ? { "/api/config-templates": builtInTemplatesFor(extraConfigs.configurations) } : {}),
    ...extraStubs,
  };
  const log = new ConnectionLog();
  const sockets = new Set<Socket>();
  let reachable = true;
  let authorized = true;
  let server: Server;
  let realtime: Realtime;

  async function listen(port: number): Promise<void> {
    server = createStubServer(distDir, unstubbedRequests, stubs);
    server.on("connection", (socket) => {
      if (!reachable) {
        socket.destroy();
        return;
      }
      sockets.add(socket);
      socket.on("close", () => sockets.delete(socket));
    });
    realtime = createRealtime(server, {
      isAuthorized: () => authorized,
      attachTerminal: async () => {
        throw new Error("this harness serves no terminals");
      },
      openLogLines: async () => {
        throw new Error("this harness serves no logs");
      },
      ...streams,
      connections: log,
    });
    server.listen(port, "127.0.0.1");
    await once(server, "listening");
  }

  async function stopServer(): Promise<void> {
    const closed = realtime.close();
    server.closeAllConnections();
    await closed;
  }

  await listen(0);
  const { port } = server!.address() as AddressInfo;
  const origin = `http://127.0.0.1:${port}`;
  const browser = await chromium.launch();

  return {
    origin,
    browser,
    unstubbedRequests,
    sendEvent: (event, data) => {
      const count = (kind: ConnectionRecord["event"]) => log.recent().filter((record) => record.event === kind).length;
      if (count("connect") === count("disconnect")) throw new Error("no client is connected");
      emitEvent(event as keyof AppEvents, data as AppEvents[keyof AppEvents]);
    },
    connections: () => log.recent(),
    setReachable: (next) => {
      reachable = next;
      if (!reachable) for (const socket of sockets) socket.destroy();
    },
    setAuthorized: (next) => {
      authorized = next;
    },
    restartServer: async () => {
      await stopServer();
      await listen(port);
    },
    setStub: (path, response) => {
      stubs[path] = response;
    },
    stop: async () => {
      await browser.close();
      await stopServer();
      rmSync(distDir, { recursive: true, force: true });
    },
  };
}
