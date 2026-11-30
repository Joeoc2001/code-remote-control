import { after, before, describe, test } from "node:test";
import assert from "node:assert/strict";
import { RELEASE_COOLDOWN_MS, releaseChainStatus, type Task } from "@crc/shared";
import { arrangeTasks, releasePositions, taskRepos } from "../packages/client/src/components/taskOrder.js";
import { releaseChainText, taskCooldownText } from "../packages/client/src/components/releaseChainText.js";
import { startClientApp, type ClientAppHarness } from "./helpers/client-app-harness.js";
import { makeTask } from "./helpers/task-fixture.js";

const LONG_AGO = "2026-02-04T00:00:00.000Z";

function approvalAt(approvedAt: string): Task["approval"] {
  return { approvedAt, headSha: "abc123", diffHash: "diff-hash-1", carriesTo: null, rebasingFrom: null };
}

function candidate(id: string, enteredAt: string, overrides: Partial<Task> = {}): Task {
  return {
    ...makeTask(id, "waiting_release", "2026-01-01T00:00:00.000Z"),
    reviewRequest: { id, url: `https://example.test/pull/${id}`, sourceBranch: `feature-${id}` },
    approval: approvalAt(LONG_AGO),
    releaseCandidate: { enteredAt, verified: null, landing: null, releasing: null },
    ...overrides,
  };
}

const TASKS: Task[] = [
  candidate("3", "2026-02-03T00:00:00.000Z"),
  makeTask("4", "agent_running", "2026-01-04T00:00:00.000Z"),
  candidate("1", "2026-02-01T00:00:00.000Z", { phase: "waiting_approval", approval: null }),
  makeTask("5", "failed", "2026-01-05T00:00:00.000Z"),
  candidate("2", "2026-02-02T00:00:00.000Z"),
  { ...makeTask("6", "waiting_ci", "2026-01-06T00:00:00.000Z"), repoFullName: "example/other" },
  { ...candidate("7", "2026-02-01T12:00:00.000Z"), repoFullName: "example/other" },
  { ...makeTask("8", "waiting_ci", "2026-01-08T00:00:00.000Z"), repoFullName: "example/third" },
  { ...candidate("9", "2026-02-01T12:00:00.000Z"), repoFullName: "example/fourth" },
];
const EXAMPLE_REPO_STACK = [TASKS[2], TASKS[4], TASKS[0]];

const ids = (tasks: Task[]) => tasks.map((task) => task.id);

describe("arranging tasks around the release-candidate stack", () => {
  const [, other, repo] = taskRepos(TASKS);

  test("lists each repository once", () => {
    assert.deepEqual(
      taskRepos(TASKS).map((listed) => listed.repoFullName),
      ["example/fourth", "example/other", "example/repo", "example/third"],
    );
    assert.deepEqual([other.repoFullName, repo.repoFullName], ["example/other", "example/repo"]);
  });

  test("shows every task in the usual order when no repository is selected", () => {
    const { releaseCandidates, others } = arrangeTasks(TASKS, null);
    assert.deepEqual(releaseCandidates, []);
    assert.deepEqual(ids(others), ["5", "1", "8", "6", "4", "3", "2", "7", "9"]);
  });

  test("puts the selected repository's stack first, in the order the tasks depend on each other", () => {
    const { releaseCandidates, others } = arrangeTasks(TASKS, repo);
    assert.deepEqual(ids(releaseCandidates), ["1", "2", "3"]);
    assert.deepEqual(ids(others), ["5", "4"]);
  });

  test("numbers release candidates per repository", () => {
    assert.deepEqual([...releasePositions(TASKS)].sort(), [["1", 1], ["2", 2], ["3", 3], ["7", 1], ["9", 1]]);
  });
});

describe("release chain status", () => {
  const approvedAt = "2026-03-01T12:00:00.000Z";
  const at = (minutes: number, ms = 0) => new Date(Date.parse(approvedAt) + minutes * 60_000 + ms);
  const member = (id: string, overrides: Partial<Task> = {}) =>
    candidate(id, `2026-02-0${id}T00:00:00.000Z`, { approval: approvalAt(approvedAt), ...overrides });
  const positions = new Map([["1", 1], ["2", 2], ["3", 3]]);

  test("uses a 15 minute cooldown", () => {
    assert.equal(RELEASE_COOLDOWN_MS, 15 * 60 * 1000);
  });

  test("has no status for an empty pool", () => {
    assert.equal(releaseChainStatus([], at(0)), null);
  });

  test("cools down until 15 minutes after the latest approval in the chain", () => {
    const later = "2026-03-01T12:10:00.000Z";
    const stack = [member("1"), member("2", { approval: approvalAt(later) }), member("3")];
    const expected = { kind: "cooling_down", readyAt: "2026-03-01T12:25:00.000Z" };
    assert.deepEqual(releaseChainStatus(stack, at(0)), expected);
    assert.deepEqual(releaseChainStatus(stack, at(16)), expected);
    assert.deepEqual(releaseChainStatus(stack, at(25, -1)), expected);
    assert.deepEqual(releaseChainStatus(stack, at(25)), { kind: "waiting" });
  });

  test("names the members that need approval again, ahead of any cooldown", () => {
    const stack = [member("1"), member("2", { approval: null }), member("3", { approval: null })];
    assert.deepEqual(releaseChainStatus(stack, at(0)), { kind: "needs_approval", taskIds: ["2", "3"] });
    assert.deepEqual(releaseChainStatus(stack, at(60)), { kind: "needs_approval", taskIds: ["2", "3"] });
  });

  test("reports a release in progress whatever else is true of the chain", () => {
    const releasing = { enteredAt: "2026-02-01T00:00:00.000Z", verified: null, landing: null, releasing: { startedAt: approvedAt } };
    const stack = [member("1", { releaseCandidate: releasing }), member("2", { approval: null })];
    assert.deepEqual(releaseChainStatus(stack, at(0)), { kind: "releasing" });
  });

  test("words each status for the repository view", () => {
    assert.equal(releaseChainText({ kind: "releasing" }, positions), "Releasing…");
    assert.equal(releaseChainText({ kind: "waiting" }, positions), "Held until the top of the chain passes");
    assert.equal(
      releaseChainText({ kind: "needs_approval", taskIds: ["2"] }, positions),
      "Held: #2 needs approval again",
    );
    assert.equal(
      releaseChainText({ kind: "needs_approval", taskIds: ["1", "2", "3"] }, positions),
      "Held: #1, #2 and #3 need approval again",
    );
    assert.match(
      releaseChainText({ kind: "cooling_down", readyAt: "2026-03-01T12:25:00.000Z" }, positions),
      /^Releases together at \d\d:\d\d \(15 minute cooldown after the latest approval\)$/,
    );
  });

  test("words a single task's own cooldown for the task view", () => {
    assert.match(taskCooldownText(member("1"), at(14)), /^Its own 15 minute cooldown ends at \d\d:\d\d\.$/);
    assert.match(taskCooldownText(member("1"), at(15)), /^Its own 15 minute cooldown ended at \d\d:\d\d\.$/);
    assert.equal(
      taskCooldownText(member("1", { approval: null }), at(0)),
      "It needs approval again before its chain can release.",
    );
    const releasing = { enteredAt: "2026-02-01T00:00:00.000Z", verified: null, landing: null, releasing: { startedAt: approvedAt } };
    assert.equal(taskCooldownText(member("1", { releaseCandidate: releasing }), at(0)), "Its chain is releasing now.");
  });
});

describe("tasks page release-candidate stack", () => {
  let harness: ClientAppHarness;

  before(async () => {
    harness = await startClientApp({
      "/api/tasks": TASKS,
      "/api/tasks/1": TASKS[2],
      "/api/tasks/2": TASKS[4],
      "/api/tasks/4": TASKS[1],
    });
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
      assert.equal(await page.locator("article").count(), 9);
      assert.equal(await page.locator("#release-candidates-heading, #other-tasks-heading").count(), 0);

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

  async function openRepo(repoFullName: string) {
    const page = await harness.browser.newPage({ timezoneId: "UTC", locale: "en-GB" });
    await page.goto(`${harness.origin}/tasks?repo=${encodeURIComponent(`github:${repoFullName}`)}`, { waitUntil: "networkidle" });
    await page.locator("#release-candidates-heading").waitFor({ timeout: 10_000 });
    return page;
  }

  const titles = async (cards: import("playwright").Locator) =>
    (await cards.locator("article h3").allTextContents()).map((text) => text.trim());

  test("splits a repository into a labelled top set of release candidates and a labelled bottom set of other tasks", async () => {
    const page = await openRepo("example/repo");
    try {
      assert.deepEqual(await page.locator("main h2").allTextContents(), ["Release candidates", "Other tasks"]);
      const top = page.locator('section[aria-labelledby="release-candidates-heading"]');
      const bottom = page.locator('section[aria-labelledby="other-tasks-heading"]');
      assert.deepEqual(await titles(top), ["#1 Task 1", "#2 Task 2", "#3 Task 3"]);
      assert.deepEqual(await titles(bottom), ["#5 Task 5", "#4 Task 4"]);
      const topBox = (await top.boundingBox())!;
      const bottomBox = (await bottom.boundingBox())!;
      assert.ok(topBox.y + topBox.height <= bottomBox.y, "the release candidates sit above the other tasks");
      assert.match((await top.locator("p").first().textContent())!, /held until every\s+member's 15 minute approval cooldown has passed and the top of the chain is\s+passing, then it merges into the main branch in one go/);
      assert.equal(await page.getByTestId("release-candidates-empty").count(), 0);
      assert.equal(await page.getByTestId("other-tasks-empty").count(), 0);
    } finally {
      await page.close();
    }
  });

  test("says which member is holding the chain, then when it releases, then that it is releasing", async () => {
    const page = await openRepo("example/repo");
    try {
      const status = page.getByTestId("release-chain-status");
      assert.equal(await status.textContent(), "Held: #1 needs approval again");

      const approvedAt = new Date();
      harness.sendEvent("task-updated", { ...TASKS[2], phase: "waiting_release", approval: approvalAt(approvedAt.toISOString()) });
      const readyAt = new Date(approvedAt.getTime() + RELEASE_COOLDOWN_MS).toISOString().slice(11, 16);
      await page.waitForFunction(() => document.querySelector('[data-testid="release-chain-status"]')?.getAttribute("data-status") === "cooling_down");
      assert.equal(await status.textContent(), `Releases together at ${readyAt} (15 minute cooldown after the latest approval)`);

      for (const task of EXAMPLE_REPO_STACK) {
        harness.sendEvent("task-updated", {
          ...task,
          approval: approvalAt(approvedAt.toISOString()),
          releaseCandidate: { ...task.releaseCandidate!, releasing: { startedAt: approvedAt.toISOString() } },
        });
      }
      await page.waitForFunction(() => document.querySelector('[data-testid="release-chain-status"]')?.getAttribute("data-status") === "releasing");
      assert.equal(await status.textContent(), "Releasing…");
    } finally {
      for (const task of EXAMPLE_REPO_STACK) harness.sendEvent("task-updated", task);
      await page.close();
    }
  });

  test("says a fully approved, cooled-down chain is held for its top to pass", async () => {
    const page = await openRepo("example/other");
    try {
      assert.equal(await page.getByTestId("release-chain-status").textContent(), "Held until the top of the chain passes");
    } finally {
      await page.close();
    }
  });

  test("keeps both headings, each with an empty-state line, when a set is empty", async () => {
    const withoutCandidates = await openRepo("example/third");
    try {
      assert.deepEqual(await withoutCandidates.locator("main h2").allTextContents(), ["Release candidates", "Other tasks"]);
      assert.equal(
        await withoutCandidates.getByTestId("release-candidates-empty").textContent(),
        "No release candidates: a task joins the chain when its PR/MR is approved.",
      );
      assert.equal(await withoutCandidates.getByTestId("release-chain-status").count(), 0);
      assert.equal(await withoutCandidates.getByTestId("release-candidate-stack").count(), 0);
      assert.deepEqual(await titles(withoutCandidates.getByTestId("other-tasks")), ["#8 Task 8"]);
    } finally {
      await withoutCandidates.close();
    }

    const withoutOthers = await openRepo("example/fourth");
    try {
      assert.deepEqual(await withoutOthers.locator("main h2").allTextContents(), ["Release candidates", "Other tasks"]);
      assert.equal(await withoutOthers.getByTestId("other-tasks-empty").textContent(), "No other tasks in this repository.");
      assert.deepEqual(await titles(withoutOthers.getByTestId("release-candidate-stack")), ["#9 Task 9"]);
    } finally {
      await withoutOthers.close();
    }
  });

  async function checkOn(page: import("playwright").Page, title: string) {
    const card = page.locator("article", { has: page.locator("h3", { hasText: title }) });
    const check = card.getByTestId("approved-check");
    if ((await check.count()) === 0) return null;
    return {
      label: await check.getAttribute("aria-label"),
      title: await check.getAttribute("title"),
      approved: await check.getAttribute("data-approved"),
      background: await check.evaluate((element) => getComputedStyle(element).backgroundColor),
      visible: await check.isVisible(),
    };
  }

  const REAPPROVAL = "Approved earlier — needs approval again after a material change";
  const TRANSPARENT = "rgba(0, 0, 0, 0)";

  for (const view of ["All repositories", "example/repo (GitHub)"]) {
    test(`marks pool members with an approved checkmark on their tile in the ${view} view`, async () => {
      const page = await harness.browser.newPage();
      try {
        await page.goto(`${harness.origin}/tasks`, { waitUntil: "networkidle" });
        await page.locator("article h3").first().waitFor({ timeout: 10_000 });
        await page.locator("#task-repo-filter").selectOption({ label: view });

        const approved = (await checkOn(page, "#2 Task 2"))!;
        assert.deepEqual([approved.label, approved.title, approved.approved, approved.visible], ["Approved", "Approved", "true", true]);
        assert.notEqual(approved.background, TRANSPARENT);

        const withdrawn = (await checkOn(page, "#1 Task 1"))!;
        assert.deepEqual([withdrawn.label, withdrawn.title, withdrawn.approved, withdrawn.visible], [REAPPROVAL, REAPPROVAL, "false", true]);
        assert.equal(withdrawn.background, TRANSPARENT);

        assert.equal(await checkOn(page, "#4 Task 4"), null);
        assert.equal(await checkOn(page, "#5 Task 5"), null);
        assert.equal(await page.getByTestId("approved-check").count(), view === "All repositories" ? 5 : 3);
      } finally {
        await page.close();
      }
    });
  }

  test("keeps the checkmark, in its needs-approval-again state, when a material change withdraws the approval", async () => {
    const page = await openRepo("example/repo");
    try {
      assert.equal((await checkOn(page, "#2 Task 2"))!.approved, "true");

      harness.sendEvent("task-updated", { ...TASKS[4], approval: null, approvalCancelledAt: new Date().toISOString(), phase: "waiting_approval" });
      await page.waitForFunction(() => document.querySelectorAll('[data-testid="approved-check"][data-approved="false"]').length === 2);

      const check = (await checkOn(page, "#2 Task 2"))!;
      assert.deepEqual([check.label, check.approved, check.visible], [REAPPROVAL, "false", true]);
      assert.equal(await page.getByTestId("release-chain-status").textContent(), "Held: #1 and #2 need approval again");
    } finally {
      harness.sendEvent("task-updated", TASKS[4]);
      await page.close();
    }
  });

  test("shows the checkmark and the task's own cooldown in the task view", async () => {
    const page = await harness.browser.newPage({ timezoneId: "UTC", locale: "en-GB" });
    try {
      await page.goto(`${harness.origin}/tasks/2`, { waitUntil: "networkidle" });
      const check = page.locator('h1 [data-testid="approved-check"]');
      await check.waitFor({ timeout: 10_000 });
      assert.equal(await check.getAttribute("aria-label"), "Approved");
      assert.equal(await page.getByTestId("release-cooldown").textContent(), "Its own 15 minute cooldown ended at 00:15.");

      await page.goto(`${harness.origin}/tasks/1`, { waitUntil: "networkidle" });
      await check.waitFor({ timeout: 10_000 });
      assert.equal(await check.getAttribute("aria-label"), REAPPROVAL);
      assert.equal(
        await page.getByTestId("release-cooldown").textContent(),
        "It needs approval again before its chain can release.",
      );

      await page.goto(`${harness.origin}/tasks/4`, { waitUntil: "networkidle" });
      await page.locator("h1", { hasText: "Task 4" }).waitFor({ timeout: 10_000 });
      assert.equal(await page.getByTestId("approved-check").count(), 0);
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
