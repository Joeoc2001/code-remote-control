import { after, before, describe, test } from "node:test";
import assert from "node:assert/strict";
import type { Task } from "./helpers/protocol.ts";
import { startClientApp, type ClientAppHarness } from "./helpers/client-app-harness.ts";
import { makeTask } from "./helpers/task-fixture.ts";

const REBASING_TASK: Task = {
  ...makeTask("12", "rebasing", "2026-01-02T00:00:00.000Z"),
  forgeRebase: { headSha: "abc123", requestedAt: "2026-01-02T00:05:00.000Z" },
};
const CI_TASK = makeTask("13", "waiting_ci", "2026-01-01T00:00:00.000Z");

describe("task phase badge", () => {
  let harness: ClientAppHarness;

  before(async () => {
    harness = await startClientApp({ "/api/tasks": [REBASING_TASK, CI_TASK] });
  });

  after(async () => {
    await harness.stop();
  });

  test("a task waiting on a forge rebase is labelled as rebasing, not as waiting on CI", async () => {
    const page = await harness.browser.newPage();
    try {
      await page.goto(`${harness.origin}/tasks`, { waitUntil: "networkidle" });
      await page.locator("article h3").first().waitFor({ timeout: 10_000 });
      const card = (title: string) => page.locator("article", { has: page.locator("h3", { hasText: title }) });

      assert.equal(await card("#12 Task 12").getByText("Rebasing", { exact: true }).count(), 1);
      assert.equal(await card("#12 Task 12").getByText("Waiting on CI", { exact: true }).count(), 0);
      assert.equal(await card("#13 Task 13").getByText("Waiting on CI", { exact: true }).count(), 1);
    } finally {
      await page.close();
    }
  });
});
