import { after, afterEach, before, beforeEach, describe, test } from "node:test";
import assert from "node:assert/strict";
import { PassThrough } from "node:stream";
import type { Page } from "playwright";
import { startClientApp, type ClientAppHarness } from "./helpers/client-app-harness.ts";
import { makeContainer } from "./helpers/container-fixture.ts";

const BANNER = "Connection lost — reconnecting...";
const CONTAINER_ID = "c".repeat(64);
const CREATED_AT = "2026-01-01T00:00:00.000Z";

describe("the browser's connection to the server", () => {
  let harness: ClientAppHarness;
  let logStreams: PassThrough[];
  let pages: Page[];

  before(async () => {
    harness = await startClientApp(
      {},
      {
        openLogLines: async () => {
          const stream = new PassThrough({ objectMode: true });
          logStreams.push(stream);
          return stream;
        },
      },
    );
  });

  after(async () => {
    await harness.stop();
  });

  beforeEach(() => {
    logStreams = [];
    pages = [];
  });

  afterEach(async () => {
    await Promise.all(pages.map((page) => page.close()));
  });

  const connects = () => harness.connections().filter((record) => record.event === "connect");

  async function until(condition: () => boolean, what: string): Promise<void> {
    const deadline = Date.now() + 15000;
    while (!condition()) {
      assert.ok(Date.now() < deadline, `timed out waiting for ${what}`);
      await new Promise((resolve) => setTimeout(resolve, 20));
    }
  }

  async function open(path: string): Promise<{ page: Page; containerFetches: () => number }> {
    const page = await harness.browser.newPage();
    page.setDefaultTimeout(15000);
    pages.push(page);
    let fetches = 0;
    page.on("request", (request) => {
      if (new URL(request.url()).pathname === "/api/containers") fetches += 1;
    });
    const before = connects().length;
    await page.goto(`${harness.origin}${path}`, { waitUntil: "networkidle" });
    await until(() => connects().length === before + 1, "the connection");
    return { page, containerFetches: () => fetches };
  }

  test("is a WebSocket, and stays the same one across route changes", async () => {
    const { page } = await open("/");
    const before = connects().length;
    for (const [path, api] of [["/tasks", "/api/tasks"], ["/quick-prompts", "/api/quick-prompts"], ["/", "/api/containers"]]) {
      const loaded = page.waitForResponse((response) => new URL(response.url()).pathname === api);
      await page.locator(`header a[href="${path}"]`).first().click();
      await page.waitForURL(`${harness.origin}${path}`);
      await (await loaded).finished();
    }
    await page.locator("main").getByTestId("spinner").waitFor({ state: "detached" });
    harness.sendEvent("container-updated", makeContainer("delivered-live", CREATED_AT, "exited"));
    await page.getByText("delivered-live").first().waitFor();
    assert.equal(connects().length, before);
  });

  test("shows a spinner until the containers have loaded", async () => {
    const page = await harness.browser.newPage();
    pages.push(page);
    let release = () => {};
    const held = new Promise<void>((resolve) => (release = resolve));
    await page.route("**/api/containers", async (route) => {
      await held;
      await route.continue();
    });
    await page.goto(`${harness.origin}/`);
    const spinner = page.locator("main").getByTestId("spinner");
    await spinner.waitFor();
    release();
    await spinner.waitFor({ state: "detached" });
  });

  test("shows the banner while the server is unreachable, then refetches", async () => {
    const { page, containerFetches } = await open("/");
    const banner = page.getByText(BANNER);
    assert.equal(await banner.count(), 0);

    harness.setReachable(false);
    await banner.waitFor();
    const fetchesWhileDown = containerFetches();
    harness.setReachable(true);
    await banner.waitFor({ state: "detached", timeout: 15000 });
    await until(() => containerFetches() > fetchesWhileDown, "the refetch");
  });

  test("refetches after a short drop instead of missing what changed meanwhile", async () => {
    const { page, containerFetches } = await open("/");
    harness.sendEvent("container-updated", makeContainer("before-drop", CREATED_AT, "exited"));
    await page.getByText("before-drop").first().waitFor();
    const fetchesBefore = containerFetches();
    const connectsBefore = connects().length;

    harness.setReachable(false);
    await until(() => harness.connections().at(-1)!.event === "disconnect", "the disconnect");
    harness.setStub("/api/containers", [makeContainer("during-drop", CREATED_AT, "exited")]);
    try {
      harness.setReachable(true);
      await page.getByText("during-drop").first().waitFor();
    } finally {
      harness.setStub("/api/containers", []);
    }
    await until(() => connects().length === connectsBefore + 1, "the reconnect");
    assert.ok(containerFetches() > fetchesBefore);
    assert.equal(await page.getByText("before-drop").count(), 0);
  });

  test("offers to reload the page while the server is unreachable", async () => {
    const { page } = await open("/");
    harness.setReachable(false);
    try {
      const reload = page.getByRole("button", { name: "Reload" });
      await reload.waitFor();
      harness.setReachable(true);
      await Promise.all([page.waitForEvent("load"), reload.click()]);
    } finally {
      harness.setReachable(true);
    }
  });

  test("stops retrying and says so when the server refuses the credentials", async () => {
    const { page } = await open("/");
    try {
      harness.setAuthorized(false);
      harness.setReachable(false);
      harness.setReachable(true);
      await page.getByText("The server refused the connection").waitFor();
      const refusals = harness.connections().filter((record) => record.event === "refused").length;
      assert.ok(refusals > 0);
      await page.waitForTimeout(3000);
      assert.equal(harness.connections().filter((record) => record.event === "refused").length, refusals);

      await page.evaluate(() => document.dispatchEvent(new Event("visibilitychange")));
      await page.waitForTimeout(1500);
      assert.equal(harness.connections().filter((record) => record.event === "refused").length, refusals);
    } finally {
      harness.setAuthorized(true);
    }
  });

  test("carries container logs, starting them afresh after a reconnect", async () => {
    const { page } = await open(`/logs/${CONTAINER_ID}`);
    await until(() => logStreams.some((stream) => !stream.destroyed), "the log stream");
    logStreams.find((stream) => !stream.destroyed)!.write(["\u001b[31mfirst line\u001b[0m", "second line"]);
    await page.getByText("first line", { exact: true }).waitFor();
    await page.getByText("second line").waitFor();

    const opened = logStreams.length;
    await harness.restartServer();
    await until(() => logStreams.length === opened + 1, "the log stream to be reopened");
    assert.ok(logStreams.slice(0, opened).every((stream) => stream.destroyed));
    logStreams.at(-1)!.write(["after restart"]);
    await page.getByText("after restart").waitFor();
    assert.equal(await page.getByText("second line").count(), 0);

    logStreams.at(-1)!.end();
    await page.getByText("Disconnected").waitFor();
  });

  test("makes no request the harness does not know", () => {
    assert.deepEqual(harness.unstubbedRequests, []);
  });
});
