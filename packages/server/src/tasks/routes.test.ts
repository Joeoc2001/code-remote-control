import { after, before, beforeEach, describe, it } from "node:test";
import assert from "node:assert/strict";
import { mkdtempSync } from "node:fs";
import type { Server } from "node:http";
import { tmpdir } from "node:os";
import { join } from "node:path";
import express from "express";
import { stubFetch, writeTestConfig, type Route } from "../testing/forge-fetch.js";
import { makeLinkedTask } from "../testing/fixtures.js";
import type { Task, TaskStep } from "../types.js";

process.env.GITHUB_TOKEN = "gh-agent";
process.env.GITHUB_MERGE_TOKEN = "gh-merge";
process.env.CRC_STATE_DIR = mkdtempSync(join(tmpdir(), "crc-task-routes-"));
process.env.CRC_CONFIG_PATH = writeTestConfig({
  configurations: [
    { name: "default", agent: "claude", oauth: { accessToken: "token" } },
    { name: "big", agent: "claude", oauth: { accessToken: "token" } },
  ],
});

const { tasksRouter } = await import("./routes.js");
const { configTemplateStore, taskStore } = await import("./runtime.js");

function allSteps(configName: string, overrides: Partial<Record<TaskStep, string>> = {}): Record<TaskStep, string> {
  return {
    create_issue: configName,
    implement: configName,
    fix_ci: configName,
    rebase: configName,
    review: configName,
    address_comments: configName,
    ...overrides,
  };
}

const realFetch = globalThis.fetch;

function crcReviewRoutes(dismissStatus = 200): Route[] {
  return [
    (request) =>
      request.url === "https://api.github.com/user"
        ? { json: { login: request.token === "gh-merge" ? "owner" : "crc-bot" } }
        : null,
    (request) =>
      request.url === "https://api.github.com/repos/acme/widgets/pulls/12/reviews?per_page=100&page=1"
        ? { json: [{ id: 9, state: "APPROVED", user: { login: "owner" } }] }
        : null,
    (request) =>
      request.url.endsWith("/dismissals")
        ? dismissStatus === 200 ? { json: {} } : { status: dismissStatus, text: "Forbidden" }
        : null,
  ];
}

describe("PATCH /api/tasks/:id approval", () => {
  let server: Server;
  let origin: string;

  before(async () => {
    const app = express();
    app.use(express.json());
    app.use(tasksRouter);
    await new Promise<void>((resolve) => {
      server = app.listen(0, "127.0.0.1", () => resolve());
    });
    const address = server.address();
    if (address === null || typeof address === "string") throw new Error("server has no port");
    origin = `http://127.0.0.1:${address.port}`;
  });

  after(async () => {
    globalThis.fetch = realFetch;
    server.closeAllConnections();
    await new Promise<void>((resolve, reject) => server.close((err) => (err ? reject(err) : resolve())));
  });

  function patch(id: string, body: unknown): Promise<Response> {
    return realFetch(`${origin}/api/tasks/${id}`, {
      method: "PATCH",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify(body),
    });
  }

  it("revokes the approval stored in CRC and withdraws CRC's approval on the forge, without touching the task's phase", async () => {
    const requests = stubFetch(crcReviewRoutes());
    taskStore.save(
      makeLinkedTask({
        id: "approved",
        phase: "waiting_ci",
        approval: { approvedAt: "2026-08-20T11:00:00.000Z", headSha: "abc123", diffHash: "diff-hash-1", carriesTo: null, rebasingFrom: null },
      }),
    );

    const before = Date.now();
    const res = await patch("approved", { approval: "revoke" });

    assert.equal(res.status, 200);
    const body = (await res.json()) as { approval: unknown; approvalCancelledAt: string; phase: string };
    assert.equal(body.approval, null);
    assert.ok(Date.parse(body.approvalCancelledAt) >= before);
    assert.equal(body.phase, "waiting_ci");
    assert.equal(taskStore.get("approved")?.approval, null);
    assert.deepEqual(
      requests.filter((request) => request.method === "PUT"),
      [
        {
          method: "PUT",
          url: "https://api.github.com/repos/acme/widgets/pulls/12/reviews/9/dismissals",
          token: "gh-merge",
          body: { message: "Approval revoked in Code Remote Control", event: "DISMISS" },
        },
      ],
    );
  });

  it("keeps the approval when the forge refuses to withdraw CRC's approval", async () => {
    stubFetch(crcReviewRoutes(403));
    const approval = { approvedAt: "2026-08-20T11:00:00.000Z", headSha: "abc123", diffHash: "diff-hash-1", carriesTo: null, rebasingFrom: null };
    taskStore.save(makeLinkedTask({ id: "refused", phase: "merging", approval }));

    const res = await patch("refused", { approval: "revoke" });

    assert.equal(res.status, 500);
    assert.deepEqual(taskStore.get("refused")?.approval, approval);
  });

  it("does not call the forge when there is no approval to revoke", async () => {
    const requests = stubFetch([]);
    taskStore.save(makeLinkedTask({ id: "unapproved" }));

    const res = await patch("unapproved", { approval: "revoke" });

    assert.equal(res.status, 200);
    assert.deepEqual(requests, []);
  });

  it("rejects any other approval value", async () => {
    const approval = { approvedAt: "2026-08-20T11:00:00.000Z", headSha: "abc123", diffHash: null, carriesTo: null, rebasingFrom: null };
    taskStore.save(makeLinkedTask({ id: "kept", approval }));

    const res = await patch("kept", { approval: "grant" });

    assert.equal(res.status, 400);
    assert.deepEqual(await res.json(), { error: "approval must be 'revoke'" });
    assert.deepEqual(taskStore.get("kept")?.approval, approval);
  });

  it("still rejects an empty patch", async () => {
    taskStore.save(makeLinkedTask({ id: "empty" }));
    const res = await patch("empty", {});
    assert.equal(res.status, 400);
    assert.deepEqual(await res.json(), { error: "Provide phase, configByStep, approval or releaseCandidate" });
  });
});

describe("choosing a task's configuration on creation", () => {
  let server: Server;
  let origin: string;

  before(async () => {
    const app = express();
    app.use(express.json());
    app.use(tasksRouter);
    await new Promise<void>((resolve) => {
      server = app.listen(0, "127.0.0.1", () => resolve());
    });
    const address = server.address();
    if (address === null || typeof address === "string") throw new Error("server has no port");
    origin = `http://127.0.0.1:${address.port}`;
  });

  beforeEach(() => {
    for (const task of taskStore.list()) taskStore.remove(task.id);
    for (const template of configTemplateStore.list()) configTemplateStore.remove(template.id);
  });

  after(async () => {
    globalThis.fetch = realFetch;
    server.closeAllConnections();
    await new Promise<void>((resolve, reject) => server.close((err) => (err ? reject(err) : resolve())));
  });

  function post(path: string, body: Record<string, unknown>): Promise<Response> {
    return realFetch(`${origin}${path}`, {
      method: "POST",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify({ repoFullName: "acme/widgets", repoSource: "github", ...body }),
    });
  }

  function fromText(body: Record<string, unknown>): Promise<Response> {
    return post("/api/tasks/from-text", { text: "Do the thing", ...body });
  }

  function stubIssues(): void {
    stubFetch([
      (request) =>
        request.url.startsWith("https://api.github.com/repos/acme/widgets/issues?state=open")
          ? { json: [{ number: 7, title: "Issue 7", html_url: "https://github.com/acme/widgets/issues/7", body: null }] }
          : null,
    ]);
  }

  it("gives a task created from text the template's mapping", async () => {
    const template = configTemplateStore.add("Split", allSteps("default", { review: "big" }));

    const res = await fromText({ templateId: template.id });

    assert.equal(res.status, 201);
    const task = (await res.json()) as Task;
    assert.deepEqual(task.configByStep, allSteps("default", { review: "big" }));
    assert.deepEqual(taskStore.get(task.id)?.configByStep, allSteps("default", { review: "big" }));
  });

  it("gives tasks created from work items the template's mapping", async () => {
    stubIssues();
    const template = configTemplateStore.add("Split", allSteps("big", { implement: "default" }));

    const res = await post("/api/tasks", { workItemIds: ["7"], templateId: template.id });

    assert.equal(res.status, 201);
    const { tasks } = (await res.json()) as { tasks: Task[] };
    assert.deepEqual(
      tasks.map((task) => task.configByStep),
      [allSteps("big", { implement: "default" })],
    );
  });

  it("resolves a built-in template to the same mapping as its configuration name", async () => {
    const fromBuiltIn = (await (await fromText({ templateId: "builtin:big" })).json()) as Task;
    const fromName = (await (await fromText({ configName: "big" })).json()) as Task;
    assert.deepEqual(fromBuiltIn.configByStep, allSteps("big"));
    assert.deepEqual(fromBuiltIn.configByStep, fromName.configByStep);
  });

  it("keeps the task's snapshot when its template is later edited or deleted", async () => {
    const template = configTemplateStore.add("Split", allSteps("default", { review: "big" }));
    const task = (await (await fromText({ templateId: template.id })).json()) as Task;

    configTemplateStore.update(template.id, { configByStep: allSteps("big") });
    assert.deepEqual(taskStore.get(task.id)?.configByStep, allSteps("default", { review: "big" }));
    configTemplateStore.remove(template.id);
    assert.deepEqual(taskStore.get(task.id)?.configByStep, allSteps("default", { review: "big" }));
  });

  it("rejects both or neither of templateId and configName, overrides with a template, and unknown templates", async () => {
    const template = configTemplateStore.add("Split", allSteps("default"));
    const cases: Array<{ body: Record<string, unknown>; error: string }> = [
      { body: {}, error: "Provide exactly one of templateId or configName" },
      { body: { templateId: template.id, configName: "default" }, error: "Provide exactly one of templateId or configName" },
      {
        body: { templateId: template.id, configByStep: { review: "big" } },
        error: "configByStep cannot be combined with templateId",
      },
      { body: { templateId: "nope" }, error: "Configuration template 'nope' not found" },
      { body: { templateId: "builtin:retired" }, error: "Configuration template 'builtin:retired' not found" },
    ];
    for (const { body, error } of cases) {
      const res = await fromText(body);
      assert.equal(res.status, 400, JSON.stringify(body));
      assert.deepEqual(await res.json(), { error });
    }
    const workItems = await post("/api/tasks", { workItemIds: ["7"] });
    assert.equal(workItems.status, 400);
    assert.deepEqual(await workItems.json(), { error: "Provide exactly one of templateId or configName" });
    assert.deepEqual(taskStore.list(), []);
  });

  it("rejects a template that references a configuration missing from the config file", async () => {
    const stale = configTemplateStore.add("Stale", allSteps("default"));
    configTemplateStore.update(stale.id, { configByStep: allSteps("default", { rebase: "retired" }) });

    const res = await fromText({ templateId: stale.id });

    assert.equal(res.status, 400);
    assert.deepEqual(await res.json(), { error: "Configuration 'retired' for step 'rebase' not found" });
    assert.deepEqual(taskStore.list(), []);
  });

  it("still creates tasks from a configuration name with per-step overrides", async () => {
    const res = await fromText({ configName: "default", configByStep: { fix_ci: "big" } });
    assert.equal(res.status, 201);
    assert.deepEqual(((await res.json()) as Task).configByStep, allSteps("default", { fix_ci: "big" }));
  });
});
