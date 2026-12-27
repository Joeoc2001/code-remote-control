import { execFileSync } from "node:child_process";
import { createServer, type Server, type ServerResponse } from "node:http";
import { mkdtempSync, readFileSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import { extname, join } from "node:path";
import { fileURLToPath } from "node:url";
import { chromium, type Browser } from "playwright";
import { TASK_STEPS, type ConfigSummary, type ConfigTemplate, type Task, type TaskStep } from "@crc/shared";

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
  "/api/tasks/task-1": stubTask,
  "/api/configs": { configurations: [{ name: "default", agent: "claude" }] },
  "/api/config-templates": builtInTemplatesFor([{ name: "default" }]),
  "/api/build-info": { buildId: "0000000" },
  "/api/root-domain": { rootDomain: "example.test" },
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
  eventStreamRequests: () => number;
  refuseEventStreams: (refuse: boolean) => void;
  hangEventStreams: (hang: boolean) => void;
  dropEventStreams: () => void;
  telemetryEntries: () => { sessionId: string; type: string; detail: Record<string, unknown> }[];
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

function startStubServer(
  distDir: string,
  unstubbedRequests: string[],
  eventStreams: Set<ServerResponse>,
  stubs: Record<string, unknown>,
  eventStreamState: { requests: number; refuse: boolean; hang: boolean },
  telemetry: { sessionId: string; type: string; detail: Record<string, unknown> }[],
): Promise<{ server: Server; origin: string }> {
  const server = createServer((req, res) => {
    const url = new URL(req.url ?? "/", "http://localhost");
    const path = url.pathname;

    if (path === "/api/events") {
      eventStreamState.requests += 1;
      if (eventStreamState.hang) return;
      if (eventStreamState.refuse) {
        res.writeHead(502).end("event stream refused");
        return;
      }
      res.writeHead(200, { "Content-Type": "text/event-stream", "Cache-Control": "no-cache" });
      res.write(":ok\n\n");
      eventStreams.add(res);
      res.on("close", () => eventStreams.delete(res));
      return;
    }

    if (path === "/api/ping") {
      res.writeHead(204).end();
      return;
    }

    if (path === "/api/client-telemetry" && req.method === "POST") {
      const chunks: Buffer[] = [];
      req.on("data", (chunk: Buffer) => chunks.push(chunk));
      req.on("end", () => {
        const batch = JSON.parse(Buffer.concat(chunks).toString()) as {
          sessionId: string;
          entries: { type: string; detail: Record<string, unknown> }[];
        };
        for (const entry of batch.entries) telemetry.push({ sessionId: batch.sessionId, ...entry });
        res.writeHead(204).end();
      });
      return;
    }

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
    res
      .writeHead(200, { "Content-Type": contentTypes[extension] ?? "application/octet-stream" })
      .end(readFileSync(join(distDir, assetPath)));
  });

  return new Promise((resolve) => {
    server.listen(0, "127.0.0.1", () => {
      const address = server.address();
      if (address === null || typeof address === "string") throw new Error("stub server has no port");
      resolve({ server, origin: `http://127.0.0.1:${address.port}` });
    });
  });
}

export async function startClientApp(extraStubs: Record<string, unknown> = {}): Promise<ClientAppHarness> {
  const distDir = buildClient();
  const unstubbedRequests: string[] = [];
  const eventStreams = new Set<ServerResponse>();
  const extraConfigs = extraStubs["/api/configs"] as { configurations: ConfigSummary[] } | undefined;
  const stubs = {
    ...apiStubs,
    ...(extraConfigs ? { "/api/config-templates": builtInTemplatesFor(extraConfigs.configurations) } : {}),
    ...extraStubs,
  };
  const eventStreamState = { requests: 0, refuse: false, hang: false };
  const telemetry: { sessionId: string; type: string; detail: Record<string, unknown> }[] = [];
  const { server, origin } = await startStubServer(distDir, unstubbedRequests, eventStreams, stubs, eventStreamState, telemetry);
  const browser = await chromium.launch();

  return {
    origin,
    browser,
    unstubbedRequests,
    sendEvent: (event, data) => {
      if (eventStreams.size === 0) throw new Error("no client is subscribed to /api/events");
      for (const stream of eventStreams) stream.write(`event: ${event}\ndata: ${JSON.stringify(data)}\n\n`);
    },
    eventStreamRequests: () => eventStreamState.requests,
    refuseEventStreams: (refuse) => {
      eventStreamState.refuse = refuse;
    },
    hangEventStreams: (hang) => {
      eventStreamState.hang = hang;
    },
    dropEventStreams: () => {
      for (const stream of eventStreams) stream.destroy();
    },
    telemetryEntries: () => telemetry,
    setStub: (path, response) => {
      stubs[path] = response;
    },
    stop: async () => {
      await browser.close();
      server.closeAllConnections();
      await new Promise<void>((resolve, reject) => server.close((err) => (err ? reject(err) : resolve())));
      rmSync(distDir, { recursive: true, force: true });
    },
  };
}
