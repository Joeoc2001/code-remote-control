import { after, before, describe, test } from "node:test";
import assert from "node:assert/strict";
import type { Page } from "playwright";
import type { InstanceState } from "./helpers/protocol.ts";
import { startClientApp, type ClientAppHarness } from "./helpers/client-app-harness.ts";
import { makeContainer, makeStatuses } from "./helpers/container-fixture.ts";

const STATUSES = "/api/containers/statuses";
const CONTAINERS = [
  makeContainer("a", "2026-01-01T00:00:00.000Z"),
  makeContainer("b", "2026-01-02T00:00:00.000Z"),
  makeContainer("c", "2026-01-03T00:00:00.000Z", "exited"),
  makeContainer("d", "2026-01-04T00:00:00.000Z"),
  makeContainer("e", "2026-01-05T00:00:00.000Z"),
  makeContainer("f", "2026-01-06T00:00:00.000Z"),
  makeContainer("g", "2026-01-07T00:00:00.000Z"),
];

const INITIAL_STATES: Record<string, InstanceState> = {
  a: "waiting",
  b: "working",
  d: "finished",
  e: "awaiting-background",
  f: "waiting",
  g: "working",
};

const statuses = (states: Record<string, InstanceState>) =>
  Object.fromEntries(Object.entries(states).map(([id, state]) => [id, makeStatuses(state)]));

describe("containers page order", () => {
  let harness: ClientAppHarness;

  before(async () => {
    harness = await startClientApp({ "/api/containers": CONTAINERS, [STATUSES]: statuses(INITIAL_STATES) });
  });

  after(async () => {
    await harness.stop();
  });

  async function cardTitles(page: Page): Promise<string[]> {
    return (await page.locator("article h3").allTextContents()).map((text) => text.trim());
  }

  async function waitForOrder(page: Page, expected: string[]): Promise<void> {
    await page
      .waitForFunction(
        (titles) =>
          JSON.stringify([...document.querySelectorAll("article h3")].map((h) => h.textContent?.trim())) ===
          JSON.stringify(titles),
        expected,
        { timeout: 10_000 },
      )
      .catch(() => undefined);
    assert.deepEqual(await cardTitles(page), expected);
  }

  test("lists waiting, then finished, then busy, then status-less containers, newest first within each", async () => {
    const page = await harness.browser.newPage();
    try {
      await page.goto(`${harness.origin}/`, { waitUntil: "domcontentloaded" });

      await waitForOrder(page, ["f", "a", "d", "g", "e", "b", "c"]);
    } finally {
      await page.close();
    }
  });

  test("moves a container to the top when its instance status changes to waiting", async () => {
    const page = await harness.browser.newPage();
    try {
      await page.goto(`${harness.origin}/`, { waitUntil: "domcontentloaded" });
      await waitForOrder(page, ["f", "a", "d", "g", "e", "b", "c"]);

      harness.setStub(STATUSES, statuses({ ...INITIAL_STATES, b: "waiting" }));
      harness.sendEvent("container-updated", CONTAINERS[1]);
      await waitForOrder(page, ["f", "b", "a", "d", "g", "e", "c"]);

      harness.setStub(STATUSES, statuses({ ...INITIAL_STATES, b: "waiting", f: "working" }));
      harness.sendEvent("container-updated", CONTAINERS[5]);
      await waitForOrder(page, ["b", "a", "d", "g", "f", "e", "c"]);
    } finally {
      await page.close();
      harness.setStub(STATUSES, statuses(INITIAL_STATES));
    }
  });

  test("titles a card with its agent's task, and drops a stopped container's status at once", async () => {
    const page = await harness.browser.newPage();
    const describedStatuses = { ...statuses(INITIAL_STATES), f: makeStatuses("waiting", "  Fix the build\n") };
    harness.setStub(STATUSES, describedStatuses);
    try {
      await page.goto(`${harness.origin}/`, { waitUntil: "domcontentloaded" });
      await waitForOrder(page, ["Fix the build", "a", "d", "g", "e", "b", "c"]);

      harness.setHung(STATUSES, true);
      harness.sendEvent("container-updated", { ...CONTAINERS[5], status: "exited" });
      await waitForOrder(page, ["a", "d", "g", "e", "b", "f", "c"]);
    } finally {
      await page.close();
      harness.setHung(STATUSES, false);
      harness.setStub(STATUSES, statuses(INITIAL_STATES));
    }
  });

  test("no unstubbed requests were made", () => {
    assert.deepEqual(harness.unstubbedRequests, []);
  });
});
