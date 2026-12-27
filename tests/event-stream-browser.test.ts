import { after, before, describe, test } from "node:test";
import assert from "node:assert/strict";
import type { Page } from "playwright";
import { startClientApp, type ClientAppHarness } from "./helpers/client-app-harness.js";
import { makeContainer } from "./helpers/container-fixture.js";

const BANNER = "Connection lost — reconnecting...";

describe("event stream and telemetry in a browser", () => {
  let harness: ClientAppHarness;

  before(async () => {
    harness = await startClientApp();
  });

  after(async () => {
    await harness.stop();
  });

  function entries(type: string, from: number) {
    return harness.telemetryEntries().slice(from).filter((entry) => entry.type === type);
  }

  async function waitFor(page: Page, condition: () => boolean, what: string): Promise<void> {
    const deadline = Date.now() + 10000;
    while (!condition()) {
      assert.ok(Date.now() < deadline, `timed out waiting for ${what}`);
      await page.waitForTimeout(50);
    }
  }

  test("keeps one event stream across route changes, still delivering events to the current page", async () => {
    const requests = harness.eventStreamRequests();
    const page = await harness.browser.newPage();
    await page.goto(harness.origin);
    await waitFor(page, () => harness.eventStreamRequests() === requests + 1, "the event stream");
    for (const path of ["/tasks", "/quick-prompts", "/tasks", "/"]) {
      await page.locator(`header a[href="${path}"]`).first().click();
      await page.waitForURL(`${harness.origin}${path}`);
    }
    await page.waitForTimeout(600);
    assert.equal(harness.eventStreamRequests(), requests + 1);

    harness.sendEvent("container-updated", makeContainer("delivered-live", "2026-01-01T00:00:00.000Z"));
    await page.getByText("delivered-live").first().waitFor();
    await page.close();
  });

  test("records the page load, and delivers the last events when the page goes away", async () => {
    const from = harness.telemetryEntries().length;
    const page = await harness.browser.newPage();
    await page.goto(harness.origin);
    await page.waitForFunction(() => document.body.innerText.length > 0);
    await page.goto("about:blank");
    await waitFor(page, () => entries("event-stream-pagehide", from).length === 1, "the pagehide entry");
    const [load] = entries("page-load", from);
    assert.equal(load.detail.navigationType, "navigate");
    assert.equal(load.detail.hasReferrer, false);
    assert.equal(load.detail.standalone, null);
    await page.close();
  });

  test("shows the banner on a hung stream, then reloads once because ordinary requests work", async () => {
    const from = harness.telemetryEntries().length;
    harness.hangEventStreams(true);
    const page = await harness.browser.newPage();
    await page.clock.install();
    await page.goto(harness.origin);
    await page.waitForFunction(() => document.body.innerText.length > 0);
    assert.equal(await page.getByText(BANNER).count(), 0);

    await page.clock.runFor(17500);
    await page.getByText(BANNER).waitFor({ timeout: 5000 });

    let loads = 0;
    page.on("load", () => (loads += 1));
    for (let step = 0; step < 20 && loads === 0; step++) {
      await page.clock.runFor(5000).catch((err: Error) => {
        if (!/navigation|destroyed/i.test(err.message)) throw err;
      });
      await page.waitForTimeout(100);
    }
    harness.hangEventStreams(false);
    await waitFor(page, () => loads === 1, "the reload");
    await waitFor(page, () => entries("event-stream-escalate", from).length === 1, "the escalation entry");
    assert.equal(entries("event-stream-escalate", from)[0].detail.reloading, true);
    assert.ok(entries("event-stream-probe", from).every((entry) => entry.detail.ok === true && entry.detail.status === 204));
    await page.close();
  });

  test("records what the terminal frame reports and ignores the same message from anywhere else", async () => {
    const container = makeContainer("box", "2026-01-01T00:00:00.000Z");
    harness.setStub("/api/containers/box", container);
    harness.setStub("/api/containers/box/code-status", { warnings: [] });
    harness.setStub("/api/containers/box/instance-status", { state: "waiting", updatedAt: null, lastActivityAt: null });
    const from = harness.telemetryEntries().length;
    const page = await harness.browser.newPage();
    await page.route("https://box.example.test/", (route) =>
      route.fulfill({ contentType: "text/html", body: "<title>terminal</title>" }),
    );
    await page.goto(`${harness.origin}/view/box`);
    await page.locator('iframe[title="Container Web View"]').waitFor();
    await waitFor(page, () => page.frames().some((frame) => frame.url() === "https://box.example.test/"), "the terminal frame");

    const post = (event: string) =>
      `window.parent.postMessage({ type: "crc-terminal-telemetry", event: "${event}", detail: { code: 1006 } }, "*")`;
    await page.evaluate(post("spoofed"));
    await page.frames().find((frame) => frame.url() === "https://box.example.test/")!.evaluate(post("socket-close"));
    await page.waitForTimeout(200);
    await page.goto("about:blank");

    await waitFor(page, () => entries("terminal-socket-close", from).length === 1, "the terminal entry");
    assert.equal(entries("terminal-socket-close", from)[0].detail.code, 1006);
    assert.deepEqual(entries("terminal-spoofed", from), []);
    await page.close();
  });
});
