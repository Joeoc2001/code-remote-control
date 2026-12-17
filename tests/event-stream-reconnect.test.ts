import { after, before, describe, test } from "node:test";
import assert from "node:assert/strict";
import { startClientApp, type ClientAppHarness } from "./helpers/client-app-harness.js";

describe("home page event stream reconnect", () => {
  let harness: ClientAppHarness;

  before(async () => {
    harness = await startClientApp();
  });

  after(async () => {
    await harness.stop();
  });

  test("recovers after the browser gives up on a refused event stream, then refetches", async () => {
    const page = await harness.browser.newPage();
    const containerFetches: number[] = [];
    page.on("request", (request) => {
      if (new URL(request.url()).pathname === "/api/containers") containerFetches.push(Date.now());
    });
    const banner = page.getByText("Connection lost — reconnecting...");

    await page.goto(harness.origin);
    await page.waitForFunction(() => document.body.innerText.length > 0);
    assert.equal(await banner.count(), 0);
    const fetchesBeforeDrop = containerFetches.length;
    const requestsBeforeDrop = harness.eventStreamRequests();

    harness.refuseEventStreams(true);
    harness.dropEventStreams();
    await banner.waitFor({ state: "visible", timeout: 10000 });

    const deadline = Date.now() + 20000;
    while (harness.eventStreamRequests() < requestsBeforeDrop + 3) {
      assert.ok(Date.now() < deadline, "the client stopped retrying the refused event stream");
      await page.waitForTimeout(200);
    }
    assert.equal(
      await page.evaluate(() => document.body.innerText.includes("Connection lost — reconnecting...")),
      true,
    );

    harness.refuseEventStreams(false);
    await banner.waitFor({ state: "detached", timeout: 15000 });
    assert.ok(containerFetches.length > fetchesBeforeDrop, "reconnecting did not refetch the containers");
    await page.close();
  });
});
