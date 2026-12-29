import { describe, test } from "node:test";
import assert from "node:assert/strict";
import type { Page } from "playwright";
import { startClientApp, type ClientAppHarness } from "./helpers/client-app-harness.js";
import { makeContainer } from "./helpers/container-fixture.js";

const CREATED_AT = "2026-01-01T00:00:00.000Z";
const STUCK = "Safari can't reconnect this page";
const STALE = "Couldn't refresh this page";
const CONTAINERS = { "/api/containers": [makeContainer("already-loaded", CREATED_AT, "exited")] };
const SILENCE_LIMIT_MS = 13_000;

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
  test("replaces hanging handshakes, then offers to reload, and recovers by itself once they work", () =>
    withApp({}, async (harness, page) => {
      const sockets = socketsOpened(page);
      harness.setRealtime("hangingHandshake");
      await page.goto(harness.origin);
      const reload = page.getByRole("button", { name: "Reload" });
      await until(() => sockets() === 2, "the second handshake", SILENCE_LIMIT_MS + 2000);
      assert.equal(await reload.count(), 0);
      await until(() => sockets() === 3, "the third handshake", SILENCE_LIMIT_MS + 2000);
      await page.getByText(STUCK).waitFor({ timeout: 5000 });

      harness.setRealtime("served");
      await until(() => connects(harness).length === 1, "the connection", SILENCE_LIMIT_MS + 2000);
      await page.getByText(STUCK).waitFor({ state: "detached" });
      const [connect] = connects(harness);
      assert.equal(connect.lastEnd, "the handshake hung");
      assert.ok(connect.hungHandshakes! >= 2);
    }));

  test("reloads when asked to", () =>
    withApp({}, async (harness, page) => {
      harness.setRealtime("hangingHandshake");
      await page.goto(harness.origin);
      const reload = page.getByRole("button", { name: "Reload" });
      await reload.waitFor();
      harness.setRealtime("served");
      await Promise.all([page.waitForEvent("load"), reload.click()]);
      await until(() => connects(harness).length === 1, "the connection");
      assert.equal(connects(harness)[0].pageConnections, 1);
    }));

  test("does not offer to reload while the server does not answer other requests either", () =>
    withApp({}, async (harness, page) => {
      const sockets = socketsOpened(page);
      harness.setRealtime("hangingHandshake");
      harness.setFailing("/api/build-info", true);
      await page.goto(harness.origin);
      await until(() => sockets() === 3, "the third handshake", 2 * SILENCE_LIMIT_MS + 2000);
      await page.waitForTimeout(1000);
      assert.equal(await page.getByRole("button", { name: "Reload" }).count(), 0);
      await page.getByText("Connection lost — reconnecting...").waitFor();
    }));

  test("replaces an open connection that went silent", () =>
    withApp({}, async (harness, page) => {
      harness.setRealtime("silent");
      const opened = page.waitForEvent("websocket");
      await page.goto(harness.origin);
      await opened;
      harness.setRealtime("served");
      await until(() => connects(harness).length === 1, "the replacement", SILENCE_LIMIT_MS + 1500);
      assert.equal(connects(harness)[0].lastEnd, "the server went silent");
      assert.equal(connects(harness)[0].pageConnections, 2);
    }));

  test("keeps a healthy connection however long nothing happens", () =>
    withApp({}, async (harness, page) => {
      await page.goto(harness.origin);
      await until(() => connects(harness).length === 1, "the connection");
      await page.waitForTimeout(28_000);
      assert.deepEqual(harness.connections().map(({ event }) => event), ["connect"]);
    }));

  test("keeps a fresh connection on returning to the page", () =>
    withApp({}, async (harness, page) => {
      await page.goto(harness.origin);
      await until(() => connects(harness).length === 1, "the connection");
      await setHidden(page, true);
      await page.waitForTimeout(500);
      await setHidden(page, false);
      await page.evaluate(() => {
        window.dispatchEvent(new Event("pageshow"));
        window.dispatchEvent(new Event("online"));
      });
      await page.waitForTimeout(2000);
      assert.deepEqual(harness.connections().map(({ event }) => event), ["connect"]);
    }));

  for (const [how, comeBack] of [
    ["becomes visible", (page: Page) => setHidden(page, false)],
    ["is shown again", (page: Page) => announce(page, "pageshow")],
    ["is back online", (page: Page) => announce(page, "online")],
  ] as const) {
    test(`replaces a stale connection at once when the page ${how}`, () =>
      withApp({}, async (harness, page) => {
        harness.setRealtime("silent");
        await page.goto(harness.origin);
        await setHidden(page, true);
        await page.waitForTimeout(14_000);
        assert.deepEqual(harness.connections(), []);
        harness.setRealtime("served");
        await comeBack(page);
        const took = await until(() => connects(harness).length === 1, "the replacement");
        assert.ok(took < 900, `took ${took} ms`);
        const [connect] = connects(harness);
        assert.equal(connect.lastEnd, "stale when the page returned");
        assert.ok(connect.hiddenMs! >= 13_000 && connect.hiddenMs! < 20_000, `hidden for ${connect.hiddenMs} ms`);
      }));
  }

  for (const [path, api, content] of [
    ["/", "/api/containers", "already-loaded"],
    ["/tasks", "/api/tasks", "No tasks yet"],
    ["/tasks/task-1", "/api/tasks/task-1", "Example work item"],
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

  test("shows what changed while its hello was on the way to the server", () =>
    withApp(CONTAINERS, async (harness, page) => {
      let holding = false;
      const held: Array<() => void> = [];
      await page.routeWebSocket("**/api/realtime", (socket) => {
        const server = socket.connectToServer();
        socket.onMessage((message) => {
          if (holding) held.push(() => server.send(message));
          else server.send(message);
        });
      });
      await page.goto(harness.origin, { waitUntil: "networkidle" });
      await page.getByText("already-loaded").first().waitFor();
      await until(() => connects(harness).length === 1, "the connection");

      holding = true;
      harness.setReachable(false);
      harness.setReachable(true);
      await until(() => held.length > 0, "the hello");
      await page.waitForTimeout(1000);
      assert.equal(connects(harness).length, 1);
      harness.setStub("/api/containers", [makeContainer("changed-meanwhile", CREATED_AT, "exited")]);
      holding = false;
      for (const release of held) release();
      await until(() => connects(harness).length === 2, "the reconnect");
      await page.getByText("changed-meanwhile").first().waitFor({ timeout: 5000 });
      assert.equal(await page.getByText("already-loaded").count(), 0);
    }));

  test("leaves a task that was deleted while the page was disconnected", () =>
    withApp({}, async (harness, page) => {
      const task = "/api/tasks/task-1";
      await page.goto(`${harness.origin}/tasks/task-1`, { waitUntil: "networkidle" });
      await page.getByText("Example work item").first().waitFor();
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

  test("keeps updating one container's badge while another's request hangs and times out", () => {
    const [hung, healthy] = ["hung", "healthy"].map((id) => makeContainer(id, CREATED_AT, "running"));
    const statusPath = ({ id }: { id: string }) => `/api/containers/${id}/instance-status`;
    const status = (state: string) => ({ state, updatedAt: null, lastActivityAt: null });
    const described = { currentTaskDescription: "A task", warnings: [] };
    return withApp(
      {
        "/api/containers": [hung, healthy],
        [statusPath(hung)]: status("working"),
        [statusPath(healthy)]: status("working"),
        [`/api/containers/${hung.id}/code-status`]: described,
        [`/api/containers/${healthy.id}/code-status`]: described,
      },
      async (harness, page) => {
        let timedOut = 0;
        page.on("requestfailed", (request) => {
          if (request.url().endsWith(statusPath(hung))) timedOut += 1;
        });
        harness.setHung(statusPath(hung), true);
        await page.goto(harness.origin);
        const working = page.getByText("Working", { exact: true });
        const waiting = page.getByText("Waiting", { exact: true });
        await working.first().waitFor({ timeout: 3000 });
        assert.equal(timedOut, 0);

        harness.setStub(statusPath(healthy), status("waiting"));
        await waiting.first().waitFor({ timeout: 7000 });
        assert.equal(timedOut, 0);

        await page.evaluate(() => {
          const seen = window as unknown as { reverted: boolean };
          seen.reverted = false;
          new MutationObserver(() => {
            seen.reverted ||= [...document.querySelectorAll("span")].some((span) => span.textContent === "Working");
          }).observe(document.body, { childList: true, subtree: true, characterData: true });
        });
        await until(() => timedOut > 0, "the time-out", 15_000);
        await page.waitForTimeout(1000);
        assert.equal(await page.evaluate(() => (window as unknown as { reverted: boolean }).reverted), false);
        assert.ok(await waiting.first().isVisible());
      },
    );
  });

  test("times out a hung request, and does not pile up polls behind it", () => {
    const running = makeContainer("polled", CREATED_AT, "running");
    const status = `/api/containers/${running.id}/instance-status`;
    return withApp(
      {
        "/api/containers": [running],
        [status]: { state: "working", updatedAt: null, lastActivityAt: null },
        [`/api/containers/${running.id}/code-status`]: { currentTaskDescription: "A task", warnings: [] },
      },
      async (harness, page) => {
        let pending = 0;
        let mostPending = 0;
        let timedOut = 0;
        page.on("request", (request) => {
          if (request.url().endsWith("/instance-status")) mostPending = Math.max(mostPending, (pending += 1));
        });
        page.on("requestfinished", (request) => {
          if (request.url().endsWith("/instance-status")) pending -= 1;
        });
        page.on("requestfailed", (request) => {
          if (!request.url().endsWith("/instance-status")) return;
          pending -= 1;
          timedOut += 1;
        });
        await page.goto(harness.origin, { waitUntil: "networkidle" });
        const badge = page.getByText("Working", { exact: true }).first();
        await badge.waitFor();
        await until(() => pending === 0, "the first polls");
        mostPending = 0;
        harness.setHung(status, true);
        await until(() => timedOut === 1, "the time-out", 20_000);
        assert.equal(mostPending, 1);
        assert.ok(await badge.isVisible());
      },
    );
  });
});

async function announce(page: Page, event: string): Promise<void> {
  await page.evaluate((event) => {
    Object.defineProperty(document, "hidden", { configurable: true, value: false });
    window.dispatchEvent(new Event(event));
  }, event);
}
