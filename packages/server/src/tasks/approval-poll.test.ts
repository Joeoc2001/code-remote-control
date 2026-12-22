import { describe, it } from "node:test";
import assert from "node:assert/strict";
import { mkdtempSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import type { Task } from "../types.js";
import type { Forge, ReviewRequestApproval } from "../forge/index.js";
import { TaskStore } from "./store.js";
import { APPROVAL_POLL_INTERVAL_MS, runApprovalPoll, type ApprovalPollDeps } from "./approval-poll.js";
import { makeAttempt, makeLinkedTask, makeTask } from "../testing/fixtures.js";

const NOW = new Date("2026-08-20T12:00:00.000Z");
const HUMAN_APPROVED_AT = "2026-08-20T11:55:00.000Z";

function forgeApproval(overrides: Partial<ReviewRequestApproval> = {}): ReviewRequestApproval {
  return { id: "12", reference: "#12", headSha: "abc123", fromFork: false, humanApprovedAt: HUMAN_APPROVED_AT, ...overrides };
}

interface HarnessOptions {
  tasks: Task[];
  approvals?: ReviewRequestApproval[];
  listError?: Error;
  beforeApprovalsReturn?: (store: TaskStore) => void;
  beforeDiffHashReturns?: (store: TaskStore) => void;
}

function makeHarness(options: HarnessOptions) {
  const store = new TaskStore(mkdtempSync(join(tmpdir(), "crc-approval-poll-")));
  for (const task of options.tasks) store.save(task);
  const listings: Array<{ source: string; repoFullName: string; ids: string[] }> = [];
  const diffHashFetches: string[] = [];
  const broadcasts: Task[] = [];
  const now = { value: NOW };

  const forgeFor = (source: string): Forge =>
    new Proxy({} as Forge, {
      get(_target, property) {
        if (property === "listApprovals") {
          return async (repoFullName: string, ids: string[]) => {
            listings.push({ source, repoFullName, ids });
            if (options.listError) throw options.listError;
            options.beforeApprovalsReturn?.(store);
            return (options.approvals ?? []).filter((approval) => ids.includes(approval.id));
          };
        }
        if (property === "getDiffHash") {
          return async (_repo: string, id: string) => {
            diffHashFetches.push(id);
            options.beforeDiffHashReturns?.(store);
            return `diff-of-${id}`;
          };
        }
        throw new Error(`The approval poll must not call forge.${String(property)}`);
      },
    });

  const deps: ApprovalPollDeps = {
    store,
    getForge: forgeFor,
    broadcastTaskUpdated: (task) => broadcasts.push(structuredClone(task)),
    now: () => now.value,
  };
  return { deps, store, options, listings, diffHashFetches, broadcasts, now };
}

const RECORDED = { approvedAt: NOW.toISOString(), headSha: "abc123", diffHash: "diff-of-12", carriesTo: null, rebasingFrom: null };
const ENTERED = { enteredAt: NOW.toISOString(), state: "pending" as const, verified: null, landing: null, releasing: null };

describe("approval poll", () => {
  it("runs on its own 30 second interval", () => {
    assert.equal(APPROVAL_POLL_INTERVAL_MS, 30_000);
  });

  const BUSY_TASKS: Array<{ name: string; task: Partial<Task> }> = [
    { name: "waiting on CI", task: { phase: "waiting_ci" } },
    { name: "waiting on a forge rebase", task: { phase: "rebasing" } },
    { name: "still being reviewed for the first time", task: { phase: "spawning", lastReviewedSha: null } },
    {
      name: "running an agent",
      task: {
        phase: "agent_running",
        activeContainerId: "c0ffee0000000000",
        activeStep: "fix_ci",
        attempts: [makeAttempt({ step: "fix_ci" })],
      },
    },
    { name: "paused", task: { phase: "paused" } },
    { name: "failed", task: { phase: "failed", error: "Step 'fix_ci' hit its spawn cap" } },
  ];

  for (const busy of BUSY_TASKS) {
    it(`records an approval and enters the release-candidate pool while the task is ${busy.name}`, async () => {
      const task = makeLinkedTask(busy.task);
      const harness = makeHarness({ tasks: [task], approvals: [forgeApproval()] });

      await runApprovalPoll(harness.deps);

      const stored = harness.store.get(task.id)!;
      assert.deepEqual(stored.approval, RECORDED);
      assert.deepEqual(stored.releaseCandidate, ENTERED);
      assert.equal(stored.phase, busy.task.phase);
      assert.equal(stored.activeContainerId, busy.task.activeContainerId ?? null);
      assert.equal(stored.error, busy.task.error ?? null);
      assert.deepEqual(harness.broadcasts.map((sent) => sent.approval), [RECORDED]);
      assert.deepEqual(harness.listings, [{ source: "github", repoFullName: "acme/widgets", ids: ["12"] }]);
    });
  }

  it("records nothing while no human has approved", async () => {
    const task = makeLinkedTask({ phase: "waiting_ci" });
    const harness = makeHarness({ tasks: [task], approvals: [forgeApproval({ humanApprovedAt: null })] });

    await runApprovalPoll(harness.deps);

    assert.equal(task.approval, null);
    assert.equal(task.releaseCandidate, null);
    assert.deepEqual(harness.diffHashFetches, []);
    assert.deepEqual(harness.broadcasts, []);
  });

  it("records nothing when the approval predates the last cancellation, and records a later one", async () => {
    const task = makeLinkedTask({ phase: "waiting_ci", approvalCancelledAt: "2026-08-20T11:58:00.000Z" });
    const harness = makeHarness({ tasks: [task], approvals: [forgeApproval()] });

    await runApprovalPoll(harness.deps);

    assert.equal(task.approval, null);
    assert.equal(task.releaseCandidate, null);
    assert.deepEqual(harness.broadcasts, []);

    harness.options.approvals = [forgeApproval({ humanApprovedAt: "2026-08-20T11:59:00.000Z" })];
    await runApprovalPoll(harness.deps);

    assert.deepEqual(task.approval, RECORDED);
  });

  it("does not resurrect an approval cancelled while the forge was being asked", async () => {
    const task = makeLinkedTask({ phase: "waiting_ci" });
    const cancel = (store: TaskStore) => {
      store.get(task.id)!.approvalCancelledAt = NOW.toISOString();
    };
    for (const hook of ["beforeApprovalsReturn", "beforeDiffHashReturns"] as const) {
      task.approvalCancelledAt = null;
      const harness = makeHarness({ tasks: [task], approvals: [forgeApproval()], [hook]: cancel });

      await runApprovalPoll(harness.deps);

      assert.equal(harness.store.get(task.id)!.approval, null, hook);
      assert.equal(harness.store.get(task.id)!.releaseCandidate, null, hook);
    }
  });

  it("skips a task deleted between the fetch and the write", async () => {
    const task = makeLinkedTask({ phase: "waiting_ci" });
    const harness = makeHarness({
      tasks: [task],
      approvals: [forgeApproval()],
      beforeDiffHashReturns: (store) => store.remove(task.id),
    });

    await runApprovalPoll(harness.deps);

    assert.deepEqual(harness.diffHashFetches, ["12"]);
    assert.equal(harness.store.get(task.id), null);
    assert.deepEqual(harness.store.list(), []);
    assert.deepEqual(harness.broadcasts, []);
  });

  it("skips a task that merged between the fetch and the write", async () => {
    const task = makeLinkedTask({ phase: "waiting_ci" });
    const harness = makeHarness({
      tasks: [task],
      approvals: [forgeApproval()],
      beforeDiffHashReturns: (store) => {
        store.get(task.id)!.phase = "checking_closure";
      },
    });

    await runApprovalPoll(harness.deps);

    assert.equal(task.approval, null);
    assert.equal(task.releaseCandidate, null);
  });

  it("neither enters the pool twice nor restarts the cooldown on repeat polls", async () => {
    const task = makeLinkedTask({ phase: "waiting_ci" });
    const harness = makeHarness({ tasks: [task], approvals: [forgeApproval()] });

    await runApprovalPoll(harness.deps);
    harness.now.value = new Date(NOW.getTime() + 60_000);
    await runApprovalPoll(harness.deps);
    await runApprovalPoll(harness.deps);

    assert.deepEqual(task.approval, RECORDED);
    assert.deepEqual(task.releaseCandidate, ENTERED);
    assert.equal(harness.broadcasts.length, 1);
    assert.deepEqual(harness.diffHashFetches, ["12"]);
  });

  it("keeps the approval time and the pool slot when the forge still approves a head that moved", async () => {
    const task = makeLinkedTask({ phase: "waiting_ci" });
    const harness = makeHarness({ tasks: [task], approvals: [forgeApproval()] });
    await runApprovalPoll(harness.deps);

    harness.now.value = new Date(NOW.getTime() + 60_000);
    harness.options.approvals = [forgeApproval({ headSha: "def456" })];
    await runApprovalPoll(harness.deps);

    assert.deepEqual(task.approval, { ...RECORDED, headSha: "def456" });
    assert.deepEqual(task.releaseCandidate, ENTERED);
  });

  for (const field of ["carriesTo", "rebasingFrom"] as const) {
    it(`leaves alone an approval whose ${field} already covers the forge's head`, async () => {
      const approval = { approvedAt: "2026-08-20T11:00:00.000Z", headSha: "older", diffHash: "diff-older", carriesTo: null, rebasingFrom: null, [field]: "abc123" };
      const task = makeLinkedTask({ phase: "waiting_ci", approval });
      const harness = makeHarness({ tasks: [task], approvals: [forgeApproval()] });

      await runApprovalPoll(harness.deps);

      assert.deepEqual(task.approval, approval);
      assert.deepEqual(harness.broadcasts, []);
    });
  }

  it("fails an idle task whose approved PR/MR comes from a fork, without entering the pool", async () => {
    const task = makeLinkedTask({ phase: "waiting_ci" });
    const harness = makeHarness({ tasks: [task], approvals: [forgeApproval({ fromFork: true })] });

    await runApprovalPoll(harness.deps);

    assert.equal(task.phase, "failed");
    assert.equal(
      task.error,
      "#12 comes from a fork, so its branch cannot be stacked with the other release candidates — merge it by hand",
    );
    assert.equal(task.approval, null);
    assert.equal(task.releaseCandidate, null);
    assert.deepEqual(harness.diffHashFetches, []);
    assert.equal(harness.store.get(task.id)!.phase, "failed");
    assert.equal(harness.broadcasts.length, 1);
  });

  it("leaves a fork PR/MR for the pipeline to fail while an agent is working on it", async () => {
    const task = makeLinkedTask({
      phase: "agent_running",
      activeContainerId: "c0ffee0000000000",
      activeStep: "fix_ci",
      attempts: [makeAttempt({ step: "fix_ci" })],
    });
    const harness = makeHarness({ tasks: [task], approvals: [forgeApproval({ fromFork: true })] });

    await runApprovalPoll(harness.deps);

    assert.equal(task.phase, "agent_running");
    assert.equal(task.approval, null);
    assert.equal(task.releaseCandidate, null);
    assert.deepEqual(harness.broadcasts, []);
  });

  it("asks each forge only about the PR/MRs of tasks that have one and have not merged", async () => {
    const tasks = [
      makeLinkedTask({ id: "open", phase: "waiting_ci" }),
      makeLinkedTask({
        id: "second",
        phase: "waiting_approval",
        reviewRequest: { id: "13", url: "https://github.com/acme/widgets/pull/13", sourceBranch: "feature-13" },
      }),
      makeTask({ id: "unlinked" }),
      makeLinkedTask({ id: "merged", phase: "merged", reviewRequest: { id: "8", url: "u", sourceBranch: "b" } }),
      makeLinkedTask({ id: "closing", phase: "checking_closure", reviewRequest: { id: "9", url: "u", sourceBranch: "b" } }),
      makeLinkedTask({
        id: "gitlab",
        repoSource: "gitlab",
        repoFullName: "acme/gadgets",
        phase: "waiting_ci",
        reviewRequest: { id: "5", url: "u", sourceBranch: "b" },
      }),
      makeTask({ id: "unlinked-elsewhere", repoFullName: "acme/empty" }),
    ];
    const harness = makeHarness({ tasks });

    await runApprovalPoll(harness.deps);

    assert.deepEqual(harness.listings, [
      { source: "github", repoFullName: "acme/widgets", ids: ["12", "13"] },
      { source: "gitlab", repoFullName: "acme/gadgets", ids: ["5"] },
    ]);
  });

  it("reports a forge failure after still polling the other repositories", async () => {
    const tasks = [
      makeLinkedTask({ id: "a", phase: "waiting_ci" }),
      makeLinkedTask({ id: "b", phase: "waiting_ci", repoFullName: "acme/gadgets" }),
    ];
    const harness = makeHarness({ tasks, listError: new Error("GitHub API error: 502 Bad Gateway") });

    await assert.rejects(runApprovalPoll(harness.deps), /Approval poll failed for 2 of 2 repositories/);

    assert.equal(harness.listings.length, 2);
    assert.deepEqual(tasks.map((task) => [task.error, task.consecutiveErrors]), [[null, 0], [null, 0]]);
  });
});
