import { after, before, beforeEach, describe, it } from "node:test";
import assert from "node:assert/strict";
import { mkdtempSync } from "node:fs";
import type { Server } from "node:http";
import { tmpdir } from "node:os";
import { join } from "node:path";
import express from "express";
import { stubFetch, writeTestConfig, type Route } from "../testing/forge-fetch.js";
import { makeLinkedTask } from "../testing/fixtures.js";
import type { Task } from "../types.js";

process.env.GITHUB_TOKEN = "gh-agent";
process.env.GITHUB_MERGE_TOKEN = "gh-merge";
process.env.CRC_STATE_DIR = mkdtempSync(join(tmpdir(), "crc-release-candidate-routes-"));
process.env.CRC_CONFIG_PATH = writeTestConfig({});

const { tasksRouter } = await import("./routes.js");
const { taskStore } = await import("./runtime.js");

const realFetch = globalThis.fetch;

const reviewRoutes: Route[] = [
  (request) =>
    request.url === "https://api.github.com/user"
      ? { json: { login: request.token === "gh-merge" ? "owner" : "crc-bot" } }
      : null,
  (request) =>
    request.url.includes("/reviews?") ? { json: [{ id: 9, state: "APPROVED", user: { login: "owner" } }] } : null,
  (request) => (request.url.endsWith("/dismissals") ? { json: {} } : null),
];

function candidate(id: string, minute: number, overrides: Partial<Task> = {}): Task {
  return makeLinkedTask({
    id,
    phase: "waiting_release",
    reviewRequest: { id, url: `https://github.com/acme/widgets/pull/${id}`, sourceBranch: `feature-${id}` },
    releaseCandidate: {
      enteredAt: `2026-08-20T11:0${minute}:00.000Z`,
      verified: { headSha: `head-${id}`, parentHeadSha: null },
      landing: { mainSha: "main-tip", headSha: `head-${id}` },
      releasing: null,
    },
    ...overrides,
  });
}

describe("removing tasks from the release-candidate stack", () => {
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

  beforeEach(() => {
    for (const task of taskStore.list()) taskStore.remove(task.id);
  });

  function request(method: string, id: string, body?: unknown): Promise<Response> {
    return realFetch(`${origin}/api/tasks/${id}`, {
      method,
      headers: { "Content-Type": "application/json" },
      body: body === undefined ? undefined : JSON.stringify(body),
    });
  }

  it("takes a middle task out, withdraws its approval and flags it and everything above it for a restack", async () => {
    const requests = stubFetch(reviewRoutes);
    taskStore.save(candidate("12", 0));
    taskStore.save(
      candidate("13", 1, {
        approval: { approvedAt: "2026-08-20T11:00:00.000Z", headSha: "head-13", diffHash: null, carriesTo: null, rebasingFrom: null },
      }),
    );
    taskStore.save(candidate("14", 2));
    taskStore.save(candidate("15", 3, { restack: { excludeBranches: ["feature-9"], requestedAt: "2026-08-20T09:00:00.000Z" } }));

    const before = Date.now();
    const res = await request("PATCH", "13", { releaseCandidate: "remove" });

    assert.equal(res.status, 200);
    const removed = taskStore.get("13")!;
    assert.equal(removed.releaseCandidate, null);
    assert.equal(removed.approval, null);
    assert.ok(Date.parse(removed.approvalCancelledAt!) >= before);
    assert.equal(removed.phase, "waiting_approval");
    assert.deepEqual(removed.restack?.excludeBranches, ["feature-12"]);
    assert.ok(Date.parse(removed.restack!.requestedAt) >= before);
    assert.ok(requests.some((sent) => sent.url.endsWith("/pulls/13/reviews/9/dismissals")));

    assert.equal(taskStore.get("12")!.restack, null);
    assert.ok(taskStore.get("12")!.releaseCandidate?.landing);
    assert.deepEqual(taskStore.get("14")!.restack?.excludeBranches, ["feature-13"]);
    assert.deepEqual(taskStore.get("14")!.releaseCandidate, {
      enteredAt: "2026-08-20T11:02:00.000Z",
      verified: null,
      landing: null,
      releasing: null,
    });
    assert.deepEqual(taskStore.get("15")!.restack?.excludeBranches, ["feature-9", "feature-13"]);
  });

  it("takes the tasks above a removed one out of a release in progress, leaving the ones below in it", async () => {
    stubFetch(reviewRoutes);
    const releasing = { startedAt: "2026-08-20T11:30:00.000Z" };
    for (const [index, id] of ["12", "13", "14"].entries()) {
      const task = candidate(id, index);
      task.releaseCandidate!.releasing = releasing;
      taskStore.save(task);
    }

    const res = await request("PATCH", "13", { releaseCandidate: "remove" });

    assert.equal(res.status, 200);
    assert.deepEqual(taskStore.get("12")!.releaseCandidate?.releasing, releasing);
    assert.equal(taskStore.get("13")!.releaseCandidate, null);
    assert.equal(taskStore.get("14")!.releaseCandidate?.releasing, null);
  });

  it("needs no restack of the bottom task itself when it is removed", async () => {
    stubFetch(reviewRoutes);
    taskStore.save(candidate("12", 0));
    taskStore.save(candidate("13", 1));

    const res = await request("PATCH", "12", { releaseCandidate: "remove" });

    assert.equal(res.status, 200);
    assert.equal(taskStore.get("12")!.restack, null);
    assert.deepEqual(taskStore.get("13")!.restack?.excludeBranches, ["feature-12"]);
  });

  it("leaves tasks in other repositories untouched", async () => {
    stubFetch(reviewRoutes);
    taskStore.save(candidate("12", 0));
    taskStore.save(candidate("13", 1, { repoFullName: "acme/gadgets" }));

    await request("PATCH", "12", { releaseCandidate: "remove" });

    assert.equal(taskStore.get("13")!.restack, null);
  });

  it("refuses to remove a task that is not a release candidate", async () => {
    taskStore.save(makeLinkedTask({ id: "loose" }));
    const res = await request("PATCH", "loose", { releaseCandidate: "remove" });
    assert.equal(res.status, 409);
    assert.deepEqual(await res.json(), { error: "Task is not a release candidate" });
  });

  it("rejects any other releaseCandidate value", async () => {
    taskStore.save(candidate("12", 0));
    const res = await request("PATCH", "12", { releaseCandidate: "add" });
    assert.equal(res.status, 400);
    assert.deepEqual(await res.json(), { error: "releaseCandidate must be 'remove'" });
  });

  it("flags the tasks above a deleted release candidate for a restack", async () => {
    taskStore.save(candidate("12", 0));
    taskStore.save(candidate("13", 1));

    const res = await request("DELETE", "12");

    assert.equal(res.status, 204);
    assert.equal(taskStore.get("12"), null);
    assert.deepEqual(taskStore.get("13")!.restack?.excludeBranches, ["feature-12"]);
  });
});
