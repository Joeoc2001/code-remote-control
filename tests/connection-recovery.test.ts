import { describe, test } from "node:test";
import assert from "node:assert/strict";
import type { Page, Request } from "playwright";
import { startClientApp, type ClientAppHarness } from "./helpers/client-app-harness.ts";
import { makeContainer, makeStatuses } from "./helpers/container-fixture.ts";

const CREATED_AT = "2026-01-01T00:00:00.000Z";
const STALE = "Couldn't refresh this page";
const CONTAINERS = { "/api/containers": [makeContainer("already-loaded", CREATED_AT, "exited")] };
const STATUSES = "/api/containers/statuses";
const RUNNING = Array.from({ length: 17 }, (_, index) => makeContainer(`running-${index}`, CREATED_AT, "running"));
const MANY_RUNNING = {
  "/api/containers": RUNNING,
  [STATUSES]: Object.fromEntries(RUNNING.map(({ id }) => [id, makeStatuses("working")])),
};

async function until(condition: () => boolean, what: string, timeoutMs = 10_000): Promise<number> {
  const started = Date.now();
  while (!condition()) {
    assert.ok(Date.now() - started < timeoutMs, `timed out waiting for ${what}`);
    await new Promise((resolve) => setTimeout(resolve, 20));
  }
  return Date.now() - started;
}

async function withApp(stubs: Record<string, unknown>, run: (harness: ClientAppHarness, page: Page) => Promise<void>) {
  const harness = await startClientApp(stubs);
  try {
    const page = await harness.browser.newPage();
    page.setDefaultTimeout(30_000);
    await run(harness, page);
    assert.deepEqual(harness.unstubbedRequests, []);
  } finally {
    await harness.stop();
  }
}

const connects = (harness: ClientAppHarness) => harness.connections().filter(({ event }) => event === "connect");

async function setHidden(page: Page, hidden: boolean): Promise<void> {
  await page.evaluate((hidden) => {
    Object.defineProperty(document, "hidden", { configurable: true, value: hidden });
    document.dispatchEvent(new Event("visibilitychange"));
  }, hidden);
}

function socketsOpened(page: Page): () => number {
  let opened = 0;
  page.on("websocket", () => (opened += 1));
  return () => opened;
}

describe("a page whose connection is in trouble", { concurrency: 8 }, () => {
  test("keeps a healthy connection however long nothing happens", () =>
    withApp({}, async (harness, page) => {
      await page.goto(harness.origin);
      await until(() => connects(harness).length === 1, "the connection");
      await page.waitForTimeout(28_000);
      assert.deepEqual(harness.connections().map(({ event }) => event), ["connect"]);
    }));

  test("opens one fresh connection on returning to the page, which carries what happens next", () =>
    withApp(CONTAINERS, async (harness, page) => {
      const sockets = socketsOpened(page);
      await page.goto(harness.origin, { waitUntil: "networkidle" });
      await until(() => connects(harness).length === 1, "the connection");
      await setHidden(page, true);
      await page.waitForTimeout(500);
      assert.equal(sockets(), 1);
      harness.setStub("/api/containers", [makeContainer("changed-meanwhile", CREATED_AT, "exited")]);
      await setHidden(page, false);
      await until(() => connects(harness).length === 2, "the fresh connection", 900);
      await page.getByText("changed-meanwhile").first().waitFor();
      harness.sendEvent("container-updated", makeContainer("delivered-live", CREATED_AT, "exited"));
      await page.getByText("delivered-live").first().waitFor();
      await page.waitForTimeout(2500);
      assert.equal(sockets(), 2);
      assert.deepEqual(harness.connections().map(({ event }) => event).sort(), ["connect", "connect", "disconnect"]);
      assert.equal(await page.getByText("Connection lost").count(), 0);
    }));

  for (const [path, api, content] of [
    ["/", "/api/containers", "already-loaded"],
    ["/tasks", "/api/tasks", "No tasks yet"],
    ["/tasks/task-1", "/api/tasks/task-1", "Task task-1"],
    ["/quick-prompts", "/api/quick-prompts", "No quick-prompts yet"],
    ["/watched-repos", "/api/watched-repos", "No watched repositories yet"],
  ]) {
    test(`keeps ${path} on screen when a refetch fails, and retries`, () =>
      withApp(CONTAINERS, async (harness, page) => {
        await page.goto(`${harness.origin}${path}`, { waitUntil: "networkidle" });
        const loaded = page.getByText(content).first();
        await loaded.waitFor();
        harness.setFailing(api, true);
        harness.setReachable(false);
        harness.setReachable(true);
        await page.getByText(STALE).waitFor();
        assert.ok(await loaded.isVisible());
        assert.equal(await page.getByRole("button", { name: "Retry" }).count(), 0);
        harness.setFailing(api, false);
        await page.getByText(STALE).waitFor({ state: "detached", timeout: 10_000 });
        assert.ok(await loaded.isVisible());
      }));
  }

  test("shows the error page when nothing has loaded yet, until a retry succeeds", () =>
    withApp(CONTAINERS, async (harness, page) => {
      harness.setFailing("/api/containers", true);
      await page.goto(harness.origin);
      await page.getByText("Failed to load containers").waitFor();
      harness.setFailing("/api/containers", false);
      await page.getByRole("button", { name: "Retry" }).click();
      await page.getByText("already-loaded").first().waitFor();
    }));

  test("leaves a task that was deleted while the page was disconnected", () =>
    withApp({}, async (harness, page) => {
      const task = "/api/tasks/task-1";
      await page.goto(`${harness.origin}/tasks/task-1`, { waitUntil: "networkidle" });
      await page.getByText("Task task-1").first().waitFor();
      harness.setReachable(false);
      harness.setMissing(task, true);
      harness.setReachable(true);
      await page.waitForURL(`${harness.origin}/tasks`);
      await page.getByText("No tasks yet").waitFor();
      let requests = 0;
      page.on("request", (request) => {
        if (request.url().endsWith(task)) requests += 1;
      });
      await page.waitForTimeout(6000);
      assert.equal(requests, 0);
    }));

  test("shows an error for a task that was already gone when the page opened", () =>
    withApp({}, async (harness, page) => {
      harness.setMissing("/api/tasks/task-1", true);
      await page.goto(`${harness.origin}/tasks/task-1`);
      await page.getByText("Failed to load task").waitFor();
      assert.equal(page.url(), `${harness.origin}/tasks/task-1`);
    }));

  test("deletes at once while the statuses of 17 containers hang", () =>
    withApp(MANY_RUNNING, async (harness, page) => {
      harness.setHung(STATUSES, true);
      await page.goto(harness.origin);
      await page.getByText("running-0").first().waitFor();
      await until(() => connects(harness).length === 1, "the connection");
      await setHidden(page, true);
      await setHidden(page, false);
      await until(() => connects(harness).length === 2, "the fresh connection");
      harness.setReachable(false);
      harness.setReachable(true);
      await until(() => connects(harness).length === 3, "the reconnect");
      await page.getByRole("button", { name: "Delete All" }).click();
      const dialog = page.getByRole("dialog");
      const started = Date.now();
      await dialog.getByRole("button", { name: "Delete All" }).click();
      await dialog.waitFor({ state: "detached" });
      const took = Date.now() - started;
      assert.ok(took < 1000, `took ${took} ms`);
    }));

  test("asks for every status in one request, and does not pile up polls behind one that hangs", () =>
    withApp(MANY_RUNNING, async (harness, page) => {
      let pending = 0;
      let mostPending = 0;
      let timedOut = 0;
      const isPoll = (request: Request) => request.url().includes("status");
      page.on("request", (request) => {
        if (isPoll(request)) mostPending = Math.max(mostPending, (pending += 1));
      });
      page.on("requestfinished", (request) => {
        if (isPoll(request)) pending -= 1;
      });
      page.on("requestfailed", (request) => {
        if (!isPoll(request)) return;
        pending -= 1;
        timedOut += 1;
      });
      await page.goto(harness.origin, { waitUntil: "networkidle" });
      const badges = page.getByText("Working", { exact: true });
      await badges.nth(RUNNING.length - 1).waitFor();
      harness.setHung(STATUSES, true);
      await until(() => pending === 1, "the hung poll");
      await setHidden(page, true);
      await setHidden(page, false);
      await until(() => connects(harness).length === 2, "the fresh connection");
      harness.sendEvent("container-updated", RUNNING[0]);
      await until(() => timedOut === 1, "the time-out", 20_000);
      assert.equal(mostPending, 1);
      assert.equal(await badges.count(), RUNNING.length);
    }));
});
