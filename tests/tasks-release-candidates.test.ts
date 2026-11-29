import { after, before, describe, test } from "node:test";
import assert from "node:assert/strict";
import type { Task } from "@crc/shared";
import { arrangeTasks, releasePositions, taskRepos } from "../packages/client/src/components/taskOrder.js";
import { startClientApp, type ClientAppHarness } from "./helpers/client-app-harness.js";
import { makeTask } from "./helpers/task-fixture.js";

function candidate(id: string, enteredAt: string, overrides: Partial<Task> = {}): Task {
  return {
    ...makeTask(id, "waiting_release", "2026-01-01T00:00:00.000Z"),
    reviewRequest: { id, url: `https://example.test/pull/${id}`, sourceBranch: `feature-${id}` },
    releaseCandidate: { enteredAt, verified: null, landing: null },
    ...overrides,
  };
}

const TASKS: Task[] = [
  candidate("3", "2026-02-03T00:00:00.000Z"),
  makeTask("4", "agent_running", "2026-01-04T00:00:00.000Z"),
  candidate("1", "2026-02-01T00:00:00.000Z", { phase: "waiting_approval" }),
  makeTask("5", "failed", "2026-01-05T00:00:00.000Z"),
  candidate("2", "2026-02-02T00:00:00.000Z"),
  { ...makeTask("6", "waiting_ci", "2026-01-06T00:00:00.000Z"), repoFullName: "example/other" },
  { ...candidate("7", "2026-02-01T12:00:00.000Z"), repoFullName: "example/other" },
];

const ids = (tasks: Task[]) => tasks.map((task) => task.id);

describe("arranging tasks around the release-candidate stack", () => {
  const [other, repo] = taskRepos(TASKS);

  test("lists each repository once", () => {
    assert.deepEqual([other.repoFullName, repo.repoFullName], ["example/other", "example/repo"]);
  });

  test("shows every task in the usual order when no repository is selected", () => {
    const { releaseCandidates, others } = arrangeTasks(TASKS, null);
    assert.deepEqual(releaseCandidates, []);
    assert.deepEqual(ids(others), ["5", "1", "6", "4", "3", "2", "7"]);
  });

  test("puts the selected repository's stack first, in the order the tasks depend on each other", () => {
    const { releaseCandidates, others } = arrangeTasks(TASKS, repo);
    assert.deepEqual(ids(releaseCandidates), ["1", "2", "3"]);
    assert.deepEqual(ids(others), ["5", "4"]);
  });

  test("numbers release candidates per repository", () => {
    assert.deepEqual([...releasePositions(TASKS)].sort(), [["1", 1], ["2", 2], ["3", 3], ["7", 1]]);
  });
});

describe("tasks page release-candidate stack", () => {
  let harness: ClientAppHarness;

  before(async () => {
    harness = await startClientApp({ "/api/tasks": TASKS });
  });

  after(async () => {
    await harness.stop();
  });

  test("filters to a repository and shows its stack above the other tasks, base first", async () => {
    const page = await harness.browser.newPage();
    try {
      await page.goto(`${harness.origin}/tasks`, { waitUntil: "networkidle" });
      await page.locator("article h3").first().waitFor({ timeout: 10_000 });
      assert.equal(await page.getByTestId("release-candidate-stack").count(), 0);
      assert.equal(await page.locator("article").count(), 7);

      await page.locator("#task-repo-filter").selectOption({ label: "example/repo (GitHub)" });

      const stack = page.getByTestId("release-candidate-stack");
      assert.deepEqual(
        (await stack.locator("article h3").allTextContents()).map((text) => text.trim()),
        ["#1 Task 1", "#2 Task 2", "#3 Task 3"],
      );
      assert.deepEqual(
        (await page.locator("article h3").allTextContents()).map((text) => text.trim()),
        ["#1 Task 1", "#2 Task 2", "#3 Task 3", "#5 Task 5", "#4 Task 4"],
      );
      assert.match(page.url(), /\?repo=github%3Aexample%2Frepo$/);
      assert.equal(await stack.getByRole("button", { name: "Remove from release" }).count(), 3);
    } finally {
      await page.close();
    }
  });

  test("keeps the selected repository when the page is opened from its URL", async () => {
    const page = await harness.browser.newPage();
    try {
      await page.goto(`${harness.origin}/tasks?repo=github%3Aexample%2Fother`, { waitUntil: "networkidle" });
      await page.locator("article h3").first().waitFor({ timeout: 10_000 });
      assert.deepEqual(
        (await page.locator("article h3").allTextContents()).map((text) => text.trim()),
        ["#7 Task 7", "#6 Task 6"],
      );
    } finally {
      await page.close();
    }
  });

  test("asks the server to remove a task from the stack", async () => {
    const page = await harness.browser.newPage();
    try {
      await page.goto(`${harness.origin}/tasks?repo=github%3Aexample%2Frepo`, { waitUntil: "networkidle" });
      const patched: unknown[] = [];
      await page.route("**/api/tasks/2", async (route) => {
        patched.push(route.request().postDataJSON());
        await route.fulfill({ json: { ...TASKS[4], releaseCandidate: null, phase: "waiting_approval" } });
      });
      page.on("dialog", (dialog) => void dialog.accept());

      const stack = page.getByTestId("release-candidate-stack");
      await stack.locator("article").nth(1).getByRole("button", { name: "Remove from release" }).click();
      await page.waitForFunction(
        () => document.querySelectorAll('[data-testid="release-candidate-stack"] article').length === 2,
      );

      assert.deepEqual(patched, [{ releaseCandidate: "remove" }]);
      assert.deepEqual(
        (await stack.locator("article h3").allTextContents()).map((text) => text.trim()),
        ["#1 Task 1", "#3 Task 3"],
      );
    } finally {
      await page.close();
    }
  });
});
