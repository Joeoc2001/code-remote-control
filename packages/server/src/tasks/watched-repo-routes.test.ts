import { after, before, beforeEach, describe, it } from "node:test";
import assert from "node:assert/strict";
import { mkdtempSync } from "node:fs";
import type { Server } from "node:http";
import { tmpdir } from "node:os";
import { join } from "node:path";
import express from "express";
import { makeReviewRequest } from "../testing/fixtures.js";
import { TASK_STEPS } from "../types.js";
import type { RepoReviewRequest, TaskStep, WatchedRepo } from "../types.js";
import { ConfigTemplateStore } from "./config-template-store.js";
import { createWatchedReposRouter } from "./watched-repo-routes.js";
import { WatchedRepoStore } from "./watched-repo-store.js";

const NOW = new Date("2026-08-20T12:00:00.000Z");
const REPO = { repoSource: "github", repoFullName: "acme/widgets" };

const allSteps = (configName: string) =>
  Object.fromEntries(TASK_STEPS.map((step) => [step, configName])) as Record<TaskStep, string>;

describe("watched-repo routes", () => {
  let server: Server;
  let origin: string;
  let store: WatchedRepoStore;
  let listOpen: () => Promise<RepoReviewRequest[]>;
  const updates: WatchedRepo[] = [];
  const removals: string[] = [];

  before(async () => {
    store = new WatchedRepoStore(mkdtempSync(join(tmpdir(), "crc-watched-repo-routes-")));
    const app = express();
    app.use(express.json());
    app.use(
      createWatchedReposRouter({
        watchedRepos: store,
        templates: new ConfigTemplateStore(mkdtempSync(join(tmpdir(), "crc-watched-repo-routes-templates-"))),
        loadConfigurations: async () => ({
          root_domain: "example.com",
          git: { email: "bot@example.com", username: "bot" },
          configurations: ["default", "big"].map((name) => ({
            name,
            agent: "claude" as const,
            oauth: { accessToken: "token" },
          })),
        }),
        getForge: () => ({ listReviewRequests: () => listOpen() }),
        broadcastWatchedRepoUpdated: (watch) => updates.push(watch),
        broadcastWatchedRepoRemoved: (id) => removals.push(id),
        now: () => NOW,
      }),
    );
    await new Promise<void>((resolve) => {
      server = app.listen(0, "127.0.0.1", () => resolve());
    });
    const address = server.address();
    if (address === null || typeof address === "string") throw new Error("server has no port");
    origin = `http://127.0.0.1:${address.port}`;
  });

  beforeEach(() => {
    store.list().forEach(({ id }) => store.remove(id));
    listOpen = async () => [makeReviewRequest({ id: "12" }), makeReviewRequest({ id: "13" })];
    updates.length = 0;
    removals.length = 0;
  });

  after(async () => {
    server.closeAllConnections();
    await new Promise<void>((resolve, reject) => server.close((err) => (err ? reject(err) : resolve())));
  });

  async function send(method: string, path: string, body?: unknown): Promise<{ status: number; body: any }> {
    const res = await fetch(`${origin}/api/watched-repos${path}`, {
      method,
      headers: { "Content-Type": "application/json" },
      body: body === undefined ? undefined : JSON.stringify(body),
    });
    const text = await res.text();
    return { status: res.status, body: text === "" ? null : JSON.parse(text) };
  }

  it("creates a watch that has already seen the PRs/MRs open at that moment", async () => {
    const created = await send("POST", "", { ...REPO, configName: "default", configByStep: { review: "big" } });
    assert.equal(created.status, 201);
    assert.deepEqual(created.body, {
      ...REPO,
      id: created.body.id,
      createdAt: NOW.toISOString(),
      configByStep: { ...allSteps("default"), review: "big" },
      paused: false,
      seenReviewRequestIds: ["12", "13"],
      pendingSince: {},
      lastCheckedAt: null,
      error: null,
    });
    assert.deepEqual(updates, [created.body]);
    assert.deepEqual((await send("GET", "")).body, [created.body]);
  });

  it("accepts a template", async () => {
    const created = await send("POST", "", { ...REPO, templateId: "builtin:big" });
    assert.deepEqual(created.body.configByStep, allSteps("big"));
  });

  for (const [label, body] of Object.entries({
    "an invalid repository": { repoSource: "github", repoFullName: "widgets", configName: "default" },
    "an unknown source": { ...REPO, repoSource: "svn", configName: "default" },
    "no configuration": REPO,
    "an unknown configuration": { ...REPO, configName: "retired" },
  })) {
    it(`rejects ${label}`, async () => {
      assert.equal((await send("POST", "", body)).status, 400);
      assert.deepEqual(store.list(), []);
    });
  }

  it("creates nothing when the open PRs/MRs cannot be listed", async () => {
    listOpen = async () => {
      throw new Error("rate limited");
    };
    const res = await send("POST", "", { ...REPO, configName: "default" });
    assert.equal(res.status, 502);
    assert.match(res.body.error, /rate limited/);
    assert.deepEqual(store.list(), []);
  });

  it("allows one watch per repository, even for simultaneous requests", async () => {
    const results = await Promise.all([1, 2].map(() => send("POST", "", { ...REPO, configName: "default" })));
    assert.deepEqual(results.map(({ status }) => status).sort(), [201, 409]);
    assert.equal((await send("POST", "", { ...REPO, configName: "default" })).status, 409);
    assert.equal(store.list().length, 1);
  });

  it("updates the pause flag and the configuration, clearing a recorded error", async () => {
    const { id } = (await send("POST", "", { ...REPO, configName: "default" })).body;
    store.update(id, { error: "boom" });

    const paused = await send("PATCH", `/${id}`, { paused: true });
    assert.equal(paused.status, 200);
    assert.equal(paused.body.paused, true);
    assert.equal(paused.body.error, null);
    assert.deepEqual(paused.body.configByStep, allSteps("default"));

    const configured = await send("PATCH", `/${id}`, { templateId: "builtin:big" });
    assert.equal(configured.body.paused, true);
    assert.deepEqual(configured.body.configByStep, allSteps("big"));
    assert.deepEqual(configured.body.seenReviewRequestIds, ["12", "13"]);
    assert.deepEqual(updates.at(-1), configured.body);
  });

  it("rejects invalid updates", async () => {
    const { id } = (await send("POST", "", { ...REPO, configName: "default" })).body;
    for (const body of [{}, { paused: "yes" }, { configName: "retired" }, { configByStep: { review: "big" } }]) {
      assert.equal((await send("PATCH", `/${id}`, body)).status, 400);
    }
    assert.equal((await send("PATCH", "/nope", { paused: true })).status, 404);
  });

  it("removes a watch", async () => {
    const { id } = (await send("POST", "", { ...REPO, configName: "default" })).body;
    assert.equal((await send("DELETE", `/${id}`)).status, 204);
    assert.deepEqual(store.list(), []);
    assert.deepEqual(removals, [id]);
    assert.equal((await send("DELETE", `/${id}`)).status, 404);
  });
});
