import { after, before, describe, test } from "node:test";
import assert from "node:assert/strict";
import {
  isPoolTerminal,
  RELEASE_COOLDOWN_MS,
  releaseChainStatus,
  releaseSlice,
  releaseStateOf,
  type ReleaseState,
  type Task,
} from "@crc/shared";
import { arrangeTasks, releasePositions, taskRepos } from "../packages/client/src/components/taskOrder.js";
import {
  releaseChainText,
  releaseNowConfirmation,
  releaseThresholdText,
  taskCooldownText,
} from "../packages/client/src/components/releaseChainText.js";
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
    releaseCandidate: { enteredAt, state: "releasable", verified: null, landing: null, releasing: null },
    ...overrides,
  };
}

function inState(task: Task, state: ReleaseState, overrides: Partial<Task> = {}): Task {
  return { ...task, ...overrides, releaseCandidate: { ...task.releaseCandidate!, state } };
}

const AWAITING: Partial<Task> = { phase: "waiting_approval", approval: null };

const TASKS: Task[] = [
  candidate("3", "2026-02-03T00:00:00.000Z"),
  makeTask("4", "agent_running", "2026-01-04T00:00:00.000Z"),
  inState(candidate("1", "2026-02-01T00:00:00.000Z", AWAITING), "awaiting_approval"),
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

describe("release states", () => {
  const base = candidate("1", "2026-02-01T00:00:00.000Z");

  test("only a release candidate has one", () => {
    assert.throws(() => releaseStateOf(makeTask("4", "waiting_ci", LONG_AGO)), /Only a release candidate has a release state/);
  });

  test("reads failed and paused from the phase, whatever was stored", () => {
    assert.equal(releaseStateOf({ ...base, phase: "failed" }), "failed");
    assert.equal(releaseStateOf({ ...base, phase: "failed", activeContainerId: "held" }), "failed");
    assert.equal(releaseStateOf({ ...base, phase: "paused" }), "paused");
  });

  test("is pending while an agent container is active or the phase shows the task is moving", () => {
    assert.equal(releaseStateOf({ ...base, activeContainerId: "c0ffee" }), "pending");
    for (const phase of ["spawning", "agent_running", "waiting_ci", "checking_closure"] as const) {
      assert.equal(releaseStateOf({ ...base, phase }), "pending", phase);
    }
  });

  test("keeps the stored state of a task at rest", () => {
    assert.equal(releaseStateOf(base), "releasable");
    assert.equal(releaseStateOf({ ...base, phase: "merging" }), "releasable");
    assert.equal(releaseStateOf(inState(base, "blocked")), "blocked");
    assert.equal(releaseStateOf(inState(base, "pending")), "pending");
    assert.equal(releaseStateOf(inState(base, "awaiting_approval", AWAITING)), "awaiting_approval");
  });

  test("downgrades a releasable task whose approval was revoked since the last check", () => {
    assert.equal(releaseStateOf({ ...base, approval: null }), "awaiting_approval");
  });

  test("is pending once an approval arrives for a task recorded as awaiting one", () => {
    assert.equal(releaseStateOf(inState(base, "awaiting_approval", { phase: "waiting_approval" })), "pending");
  });
});

describe("to-be-released slice", () => {
  const member = (id: string, state: ReleaseState = "releasable", overrides: Partial<Task> = {}) =>
    inState(candidate(id, `2026-02-0${id}T00:00:00.000Z`), state, overrides);
  const sliceIds = (stack: Task[]) => ids(releaseSlice(stack));

  test("is the longest releasable run from the bottom of the stack", () => {
    assert.deepEqual(sliceIds([]), []);
    assert.deepEqual(sliceIds([member("1"), member("2"), member("3")]), ["1", "2", "3"]);
    assert.deepEqual(sliceIds([member("1"), member("2"), member("3", "awaiting_approval", AWAITING)]), ["1", "2"]);
  });

  test("stops at the first member that is not releasable, however ready the ones above it are", () => {
    for (const second of [
      member("2", "awaiting_approval", AWAITING),
      member("2", "blocked"),
      member("2", "pending"),
      member("2", "releasable", { phase: "failed" }),
      member("2", "releasable", { phase: "paused" }),
      member("2", "releasable", { activeContainerId: "c0ffee", phase: "agent_running" }),
    ]) {
      assert.deepEqual(sliceIds([member("1"), second, member("3")]), ["1"], releaseStateOf(second));
      assert.deepEqual(sliceIds([second, member("3")]), [], releaseStateOf(second));
    }
  });

  test("is the releasing members while a release is in progress, and never widens to others", () => {
    const releasing = (id: string, state: ReleaseState) => {
      const task = member(id, state);
      return { ...task, releaseCandidate: { ...task.releaseCandidate!, releasing: { startedAt: LONG_AGO } } };
    };
    assert.deepEqual(sliceIds([releasing("1", "pending"), releasing("2", "releasable"), member("3")]), ["1", "2"]);
    assert.deepEqual(sliceIds([member("1"), releasing("2", "releasable")]), []);
  });

  test("the pool is terminal when no member is pending", () => {
    assert.equal(isPoolTerminal([]), true);
    assert.equal(
      isPoolTerminal([
        member("1"),
        member("2", "awaiting_approval", AWAITING),
        member("3", "blocked"),
        member("4", "pending", { phase: "failed" }),
        member("5", "pending", { phase: "paused" }),
      ]),
      true,
    );
    assert.equal(isPoolTerminal([member("1"), member("2", "pending")]), false);
    assert.equal(isPoolTerminal([member("1"), member("2", "releasable", { phase: "waiting_ci" })]), false);
    assert.equal(isPoolTerminal([member("1"), member("2", "releasable", { activeContainerId: "c0ffee" })]), false);
  });
});

describe("release chain status", () => {
  const approvedAt = "2026-03-01T12:00:00.000Z";
  const at = (minutes: number, ms = 0) => new Date(Date.parse(approvedAt) + minutes * 60_000 + ms);
  const member = (id: string, overrides: Partial<Task> = {}) =>
    candidate(id, `2026-02-0${id}T00:00:00.000Z`, { approval: approvalAt(approvedAt), ...overrides });
  const awaiting = (id: string) => inState(member(id, AWAITING), "awaiting_approval");
  const positions = new Map([["1", 1], ["2", 2], ["3", 3]]);

  test("uses a 15 minute cooldown", () => {
    assert.equal(RELEASE_COOLDOWN_MS, 15 * 60 * 1000);
  });

  test("has no status for an empty pool", () => {
    assert.equal(releaseChainStatus([], at(0)), null);
  });

  test("cools down until 15 minutes after the latest approval in the slice", () => {
    const later = "2026-03-01T12:10:00.000Z";
    const stack = [member("1"), member("2", { approval: approvalAt(later) }), member("3")];
    const expected = { kind: "cooling_down", sliceSize: 3, readyAt: "2026-03-01T12:25:00.000Z" };
    assert.deepEqual(releaseChainStatus(stack, at(0)), expected);
    assert.deepEqual(releaseChainStatus(stack, at(16)), expected);
    assert.deepEqual(releaseChainStatus(stack, at(25, -1)), expected);
    assert.deepEqual(releaseChainStatus(stack, at(25)), { kind: "ready", sliceSize: 3 });
  });

  test("ignores the cooldown of a member outside the slice", () => {
    const later = "2026-03-01T12:10:00.000Z";
    const stack = [member("1"), awaiting("2"), member("3", { approval: approvalAt(later) })];
    assert.deepEqual(releaseChainStatus(stack, at(14)), { kind: "cooling_down", sliceSize: 1, readyAt: "2026-03-01T12:15:00.000Z" });
    assert.deepEqual(releaseChainStatus(stack, at(15)), { kind: "ready", sliceSize: 1 });
  });

  test("says nothing is releasable when the bottom member is not, ahead of anything else", () => {
    const stack = [awaiting("1"), member("2"), inState(member("3"), "pending")];
    assert.deepEqual(releaseChainStatus(stack, at(0)), { kind: "nothing_releasable" });
    assert.deepEqual(releaseChainStatus(stack, at(60)), { kind: "nothing_releasable" });
  });

  test("names the pending members holding the slice, ahead of its cooldown", () => {
    const stack = [member("1"), inState(member("2"), "pending"), member("3", { phase: "waiting_ci" })];
    const expected = { kind: "waiting_for_terminal", sliceSize: 1, taskIds: ["2", "3"] };
    assert.deepEqual(releaseChainStatus(stack, at(0)), expected);
    assert.deepEqual(releaseChainStatus(stack, at(60)), expected);
  });

  test("is not held by members that are awaiting approval, failed, paused or blocked", () => {
    const stack = [
      member("1"),
      awaiting("2"),
      member("3", { phase: "failed" }),
      member("4", { phase: "paused" }),
      inState(member("5"), "blocked"),
    ];
    assert.deepEqual(releaseChainStatus(stack, at(15)), { kind: "ready", sliceSize: 1 });
  });

  test("reports a release in progress whatever else is true of the chain", () => {
    const releasing = { enteredAt: "2026-02-01T00:00:00.000Z", state: "pending" as const, verified: null, landing: null, releasing: { startedAt: approvedAt } };
    const stack = [member("1", { releaseCandidate: releasing }), awaiting("2")];
    assert.deepEqual(releaseChainStatus(stack, at(0)), { kind: "releasing", sliceSize: 1 });
  });

  test("words each status for the repository view", () => {
    assert.equal(releaseChainText({ kind: "releasing", sliceSize: 2 }, positions), "Releasing…");
    assert.equal(releaseChainText({ kind: "nothing_releasable" }, positions), "Nothing to release: #1 is not approved and ready");
    assert.equal(releaseChainText({ kind: "ready", sliceSize: 1 }, positions), "#1 releases on the next check");
    assert.equal(releaseChainText({ kind: "ready", sliceSize: 3 }, positions), "#1–#3 release together on the next check");
    assert.equal(
      releaseChainText({ kind: "waiting_for_terminal", sliceSize: 1, taskIds: ["2"] }, positions),
      "#1 held: waiting for #2 to settle",
    );
    assert.equal(
      releaseChainText({ kind: "waiting_for_terminal", sliceSize: 2, taskIds: ["1", "2", "3"] }, positions),
      "#1–#2 held: waiting for #1, #2 and #3 to settle",
    );
    assert.match(
      releaseChainText({ kind: "cooling_down", sliceSize: 2, readyAt: "2026-03-01T12:25:00.000Z" }, positions),
      /^#1–#2 release together at \d\d:\d\d \(15 minute cooldown after the latest approval\)$/,
    );
    assert.match(
      releaseChainText({ kind: "cooling_down", sliceSize: 1, readyAt: "2026-03-01T12:25:00.000Z" }, positions),
      /^#1 releases at \d\d:\d\d \(15 minute cooldown after the latest approval\)$/,
    );
  });

  test("labels the threshold line with the slice above it", () => {
    assert.equal(releaseThresholdText(0, 3, false), "Nothing is releasable yet: a release starts from #1");
    assert.equal(releaseThresholdText(1, 3, false), "Released together: #1 above this line · held below");
    assert.equal(releaseThresholdText(2, 3, false), "Released together: #1–#2 above this line · held below");
    assert.equal(releaseThresholdText(3, 3, false), "Released together: #1–#3 above this line");
    assert.equal(releaseThresholdText(2, 3, true), "Releasing now: #1–#2 above this line · held below");
  });

  test("names how many tasks an immediate release merges and how many it leaves", () => {
    assert.equal(
      releaseNowConfirmation(1, 1),
      "Merge release candidate #1 into the main branch now, without waiting for the cooldown or for the other tasks to settle?",
    );
    assert.equal(
      releaseNowConfirmation(2, 3),
      "Merge release candidates #1–#2 into the main branch now, without waiting for the cooldown or for the other tasks to settle? The task below the line stays in the pool.",
    );
    assert.match(releaseNowConfirmation(1, 4), /^Merge release candidate #1 into .* The 3 tasks below the line stay in the pool\.$/);
  });

  test("says in the task view whether a task is part of the next release, and why not", () => {
    assert.match(
      taskCooldownText(member("1"), at(14)),
      /^It is ready: it releases once every task below it in the chain is ready too\. Its own 15 minute cooldown ends at \d\d:\d\d\.$/,
    );
    assert.match(taskCooldownText(member("1"), at(15)), /Its own 15 minute cooldown ended at \d\d:\d\d\.$/);
    assert.equal(
      taskCooldownText(awaiting("1"), at(0)),
      "It needs approval again, so it and everything stacked on it stay out of the next release.",
    );
    assert.equal(
      taskCooldownText(member("1", { phase: "failed" }), at(0)),
      "It has failed, so it and everything stacked on it stay out of the next release until it is retried or removed.",
    );
    assert.equal(
      taskCooldownText(member("1", { phase: "paused" }), at(0)),
      "It is paused, so it and everything stacked on it stay out of the next release until it is resumed or removed.",
    );
    assert.equal(
      taskCooldownText(inState(member("1"), "blocked"), at(0)),
      "It is blocked behind a failed or paused task earlier in the chain, so it is not part of the next release.",
    );
    assert.equal(
      taskCooldownText(member("1", { phase: "waiting_ci" }), at(0)),
      "It is still being worked on, so it is not part of the next release and holds the automatic release until it settles.",
    );
    const releasing = { enteredAt: "2026-02-01T00:00:00.000Z", state: "pending" as const, verified: null, landing: null, releasing: { startedAt: approvedAt } };
    assert.equal(taskCooldownText(member("1", { releaseCandidate: releasing }), at(0)), "It is releasing now.");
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
      assert.match(
        (await top.locator("p").first().textContent())!.replace(/\s+/g, " "),
        /Once every member has settled \(ready, awaiting approval, failed, paused or blocked behind one of those\), the approved and ready members at the front of the chain merge into the main branch in one go after their 15 minute approval cooldown, from the top of this list down to the line\. Everything below the line stays in the pool for a later release\./,
      );
      assert.equal(await page.getByTestId("release-candidates-empty").count(), 0);
      assert.equal(await page.getByTestId("other-tasks-empty").count(), 0);
    } finally {
      await page.close();
    }
  });

  async function stackLayout(page: import("playwright").Page): Promise<string[]> {
    return page.getByTestId("release-candidate-stack").evaluate((list) =>
      [...list.children].map((item) =>
        item.getAttribute("data-testid") === "release-threshold"
          ? `--- ${item.textContent!.trim()} ---`
          : `${item.getAttribute("data-in-slice") === "true" ? "in" : "held"}: ${item.querySelector("h3")!.textContent!.trim()}`,
      ),
    );
  }

  const waitForStatus = (page: import("playwright").Page, kind: string) =>
    page.waitForFunction(
      (wanted) => document.querySelector('[data-testid="release-chain-status"]')?.getAttribute("data-status") === wanted,
      kind,
    );

  test("draws the threshold line under the slice and moves it as the members settle, cool down and release", async () => {
    const page = await openRepo("example/repo");
    try {
      const status = page.getByTestId("release-chain-status");
      const button = page.getByTestId("release-now");
      assert.equal(await status.textContent(), "Nothing to release: #1 is not approved and ready");
      assert.deepEqual(await stackLayout(page), [
        "--- Nothing is releasable yet: a release starts from #1 ---",
        "held: #1 Task 1",
        "held: #2 Task 2",
        "held: #3 Task 3",
      ]);
      assert.equal(await button.textContent(), "Release immediately");
      assert.equal(await button.isDisabled(), true);

      const approvedAt = new Date();
      const approved = inState(TASKS[2], "releasable", { phase: "waiting_release", approval: approvalAt(approvedAt.toISOString()) });
      harness.sendEvent("task-updated", approved);
      const readyAt = new Date(approvedAt.getTime() + RELEASE_COOLDOWN_MS).toISOString().slice(11, 16);
      await waitForStatus(page, "cooling_down");
      assert.equal(await status.textContent(), `#1–#3 release together at ${readyAt} (15 minute cooldown after the latest approval)`);
      assert.deepEqual(await stackLayout(page), [
        "in: #1 Task 1",
        "in: #2 Task 2",
        "in: #3 Task 3",
        "--- Released together: #1–#3 above this line ---",
      ]);
      assert.equal(await button.isDisabled(), false);

      harness.sendEvent("task-updated", { ...TASKS[4], phase: "waiting_ci" });
      await waitForStatus(page, "waiting_for_terminal");
      assert.equal(await status.textContent(), "#1 held: waiting for #2 to settle");
      assert.deepEqual(await stackLayout(page), [
        "in: #1 Task 1",
        "--- Released together: #1 above this line · held below ---",
        "held: #2 Task 2",
        "held: #3 Task 3",
      ]);
      assert.equal(await button.isDisabled(), false);

      harness.sendEvent("task-updated", TASKS[4]);
      harness.sendEvent("task-updated", inState(TASKS[0], "awaiting_approval", AWAITING));
      await page.waitForFunction(() => document.querySelector('[data-testid="release-threshold"]')?.getAttribute("data-slice-size") === "2");
      assert.equal(await status.textContent(), `#1–#2 release together at ${readyAt} (15 minute cooldown after the latest approval)`);
      assert.deepEqual(await stackLayout(page), [
        "in: #1 Task 1",
        "in: #2 Task 2",
        "--- Released together: #1–#2 above this line · held below ---",
        "held: #3 Task 3",
      ]);

      for (const task of [approved, TASKS[4]]) {
        harness.sendEvent("task-updated", {
          ...task,
          releaseCandidate: { ...task.releaseCandidate!, releasing: { startedAt: approvedAt.toISOString() } },
        });
      }
      await waitForStatus(page, "releasing");
      assert.equal(await status.textContent(), "Releasing…");
      assert.deepEqual(await stackLayout(page), [
        "in: #1 Task 1",
        "in: #2 Task 2",
        "--- Releasing now: #1–#2 above this line · held below ---",
        "held: #3 Task 3",
      ]);
      assert.equal(await button.isDisabled(), true);
    } finally {
      for (const task of EXAMPLE_REPO_STACK) harness.sendEvent("task-updated", task);
      await page.close();
    }
  });

  test("puts the line below a fully releasable, cooled-down chain and says it releases on the next check", async () => {
    const page = await openRepo("example/other");
    try {
      assert.equal(await page.getByTestId("release-chain-status").textContent(), "#1 releases on the next check");
      assert.deepEqual(await stackLayout(page), ["in: #7 Task 7", "--- Released together: #1 above this line ---"]);
      assert.equal(await page.getByTestId("release-now").isDisabled(), false);
    } finally {
      await page.close();
    }
  });

  test("draws the line between the slice and the held members, visibly separating them", async () => {
    const page = await openRepo("example/repo");
    try {
      harness.sendEvent("task-updated", inState(TASKS[2], "releasable", { phase: "waiting_release", approval: approvalAt(LONG_AGO) }));
      harness.sendEvent("task-updated", inState(TASKS[4], "blocked"));
      await waitForStatus(page, "ready");
      assert.deepEqual(await stackLayout(page), [
        "in: #1 Task 1",
        "--- Released together: #1 above this line · held below ---",
        "held: #2 Task 2",
        "held: #3 Task 3",
      ]);
      const line = page.getByTestId("release-threshold");
      assert.equal(await line.isVisible(), true);
      assert.equal(await line.getAttribute("role"), "separator");
      const cards = page.getByTestId("release-candidate-stack").locator("article");
      const [first, second, lineBox] = [(await cards.nth(0).boundingBox())!, (await cards.nth(1).boundingBox())!, (await line.boundingBox())!];
      assert.ok(first.y + first.height <= lineBox.y && lineBox.y + lineBox.height <= second.y, "the line sits between #1 and #2");

      const states = async (title: string) =>
        page.locator("article", { has: page.locator("h3", { hasText: title }) }).getByTestId("release-state").allTextContents();
      assert.deepEqual(await states("#1 Task 1"), []);
      assert.deepEqual(await states("#2 Task 2"), ["Blocked"]);
      assert.deepEqual(await states("#3 Task 3"), []);
    } finally {
      for (const task of EXAMPLE_REPO_STACK) harness.sendEvent("task-updated", task);
      await page.close();
    }
  });

  test("Release immediately asks first, then tells the server to release the repository's slice", async () => {
    const page = await openRepo("example/other");
    try {
      const posted: unknown[] = [];
      const releasing = { ...TASKS[6], releaseCandidate: { ...TASKS[6].releaseCandidate!, releasing: { startedAt: LONG_AGO } } };
      await page.route("**/api/release-candidates/release", async (route) => {
        posted.push([route.request().method(), route.request().postDataJSON()]);
        await route.fulfill({ json: [releasing] });
      });
      const dialogs: string[] = [];
      let accept = false;
      page.on("dialog", (dialog) => {
        dialogs.push(dialog.message());
        void (accept ? dialog.accept() : dialog.dismiss());
      });
      const button = page.getByTestId("release-now");

      await button.click();
      assert.deepEqual(dialogs, [
        "Merge release candidate #1 into the main branch now, without waiting for the cooldown or for the other tasks to settle?",
      ]);
      assert.deepEqual(posted, []);
      assert.equal(await page.getByTestId("release-chain-status").getAttribute("data-status"), "ready");

      accept = true;
      await button.click();
      await waitForStatus(page, "releasing");

      assert.deepEqual(posted, [["POST", { repoSource: "github", repoFullName: "example/other" }]]);
      assert.equal(await page.getByTestId("release-chain-status").textContent(), "Releasing…");
      assert.equal(await button.isDisabled(), true);
      assert.equal(await page.getByTestId("release-now-error").count(), 0);
    } finally {
      harness.sendEvent("task-updated", TASKS[6]);
      await page.close();
    }
  });

  test("shows why the server refused an immediate release", async () => {
    const page = await openRepo("example/other");
    try {
      await page.route("**/api/release-candidates/release", (route) =>
        route.fulfill({ status: 409, json: { error: "A release is already in progress" } }),
      );
      page.on("dialog", (dialog) => void dialog.accept());

      await page.getByTestId("release-now").click();

      const error = page.getByTestId("release-now-error");
      await error.waitFor({ timeout: 10_000 });
      assert.equal(await error.textContent(), "A release is already in progress");
      assert.equal(await page.getByTestId("release-chain-status").getAttribute("data-status"), "ready");
      assert.equal(await page.getByTestId("release-now").isDisabled(), false);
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
      assert.equal(await page.getByTestId("release-chain-status").textContent(), "Nothing to release: #1 is not approved and ready");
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
      assert.equal(
        await page.getByTestId("release-cooldown").textContent(),
        "It is ready: it releases once every task below it in the chain is ready too. Its own 15 minute cooldown ended at 00:15.",
      );

      await page.goto(`${harness.origin}/tasks/1`, { waitUntil: "networkidle" });
      await check.waitFor({ timeout: 10_000 });
      assert.equal(await check.getAttribute("aria-label"), REAPPROVAL);
      assert.equal(
        await page.getByTestId("release-cooldown").textContent(),
        "It needs approval again, so it and everything stacked on it stay out of the next release.",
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
