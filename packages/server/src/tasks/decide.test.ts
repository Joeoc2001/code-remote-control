import { describe, it } from "node:test";
import assert from "node:assert/strict";
import type { RepoReviewRequest, Task, TaskAttempt } from "../types.js";
import {
  completedReviews,
  decide,
  FORGE_REBASE_TIMEOUT_MS,
  NIT_THREAD_REVIEW_LIMIT,
  PER_STEP_SPAWN_CAP,
  reachedApprovalStage,
  REVIEW_CYCLE_CAP,
  type StackContext,
  STANDALONE_STACK,
  type TaskDecision,
  TOTAL_SPAWN_CAP,
} from "./decide.js";
import { makeAttempt, makeLinkedTask, makeReviewRequest, makeTask, makeTextTask, makeWatchedTask } from "../testing/fixtures.js";
import { makeNewTask } from "./new-task.js";

const NOW = new Date("2026-08-20T12:00:00.000Z");
const CHANGED_DIFF = "sha256-of-a-different-diff";
const REVIEWED_DIFF = "sha256-of-the-reviewed-diff";

function diffHash(hash: string) {
  let calls = 0;
  return {
    fetch: async () => {
      calls += 1;
      return hash;
    },
    calls: () => calls,
  };
}

const changedDiff = () => async () => CHANGED_DIFF;

const noDiffFetch = async (): Promise<string> => {
  throw new Error("getDiffHash should not have been called");
};

describe("decide: terminal and guard states", () => {
  it("does nothing for paused tasks", async () => {
    assert.deepEqual(await decide(makeTask({ phase: "paused" }), null, noDiffFetch), {
      kind: "noop",
      phase: null,
    });
  });

  it("does nothing for merged tasks", async () => {
    assert.deepEqual(await decide(makeTask({ phase: "merged" }), null, noDiffFetch), {
      kind: "noop",
      phase: null,
    });
  });

  it("does nothing for failed tasks", async () => {
    assert.deepEqual(await decide(makeTask({ phase: "failed" }), null, noDiffFetch), {
      kind: "noop",
      phase: null,
    });
  });

  it("throws if called while an agent container is active", async () => {
    await assert.rejects(() =>
      decide(makeTask({ activeContainerId: "c0ffee0000000000" }), null, noDiffFetch),
    );
  });

  it("throws if given forge state for a task with no linked PR/MR", async () => {
    await assert.rejects(() => decide(makeTask(), makeReviewRequest(), noDiffFetch));
  });

  it("throws if the linked PR/MR's forge state is missing", async () => {
    await assert.rejects(() => decide(makeLinkedTask(), null, noDiffFetch));
  });
});

describe("decide: text tasks (no work item yet)", () => {
  it("spawns a create_issue agent for a fresh text task", async () => {
    assert.deepEqual(await decide(makeTextTask(), null, noDiffFetch), {
      kind: "spawn",
      step: "create_issue",
      headShaBefore: null,
      diffHashBefore: null,
    });
  });

  it("fails when create_issue already ran without reporting an issue URL", async () => {
    const task = makeTextTask({
      attemptsByStep: { create_issue: 1, implement: 0, fix_ci: 0, rebase: 0, review: 0, address_comments: 0 },
    });
    const decision = await decide(task, null, noDiffFetch);
    assert.equal(decision.kind, "fail");
    assert.match((decision as { reason: string }).reason, /finished without reporting a created issue URL/);
  });

  it("attributes the failure to the attempt error when create_issue did not finish cleanly", async () => {
    const task = makeTextTask({
      attemptsByStep: { create_issue: 1, implement: 0, fix_ci: 0, rebase: 0, review: 0, address_comments: 0 },
      attempts: [
        makeAttempt({
          step: "create_issue",
          finishedAt: "2026-08-20T12:00:00.000Z",
          error: "Attempt still not finished after 24 hours (poked 47 times)",
        }),
      ],
    });
    const decision = await decide(task, null, noDiffFetch);
    assert.equal(decision.kind, "fail");
    assert.match((decision as { reason: string }).reason, /not finished after 24 hours \(poked 47 times\)/);
  });

  it("throws if given forge state before the issue exists", async () => {
    await assert.rejects(() => decide(makeTextTask(), makeReviewRequest(), noDiffFetch));
  });

  it("spawns an implement agent once the created issue has been adopted", async () => {
    const task = makeTextTask({
      workItem: makeTask().workItem,
      createdIssueUrl: "https://github.com/acme/widgets/issues/7",
      attemptsByStep: { create_issue: 1, implement: 0, fix_ci: 0, rebase: 0, review: 0, address_comments: 0 },
    });
    assert.deepEqual(await decide(task, null, noDiffFetch), {
      kind: "spawn",
      step: "implement",
      headShaBefore: null,
      diffHashBefore: null,
    });
  });
});

describe("decide: rules 0-1 (no PR/MR yet)", () => {
  it("rule 0: spawns an implement agent for a fresh task", async () => {
    assert.deepEqual(await decide(makeTask(), null, noDiffFetch), {
      kind: "spawn",
      step: "implement",
      headShaBefore: null,
      diffHashBefore: null,
    });
  });

  it("rule 1: fails when implement already ran without opening a PR/MR", async () => {
    const task = makeTask({
      attemptsByStep: { create_issue: 0, implement: 1, fix_ci: 0, rebase: 0, review: 0, address_comments: 0 },
    });
    const decision = await decide(task, null, noDiffFetch);
    assert.equal(decision.kind, "fail");
    assert.match((decision as { reason: string }).reason, /finished without opening/);
  });

  it("rule 1: attributes the failure to the attempt error when implement did not finish cleanly", async () => {
    const task = makeTask({
      attemptsByStep: { create_issue: 0, implement: 1, fix_ci: 0, rebase: 0, review: 0, address_comments: 0 },
      attempts: [
        {
          step: "implement",
          containerId: "c0ffee0000000000",
          headShaBefore: null,
          diffHashBefore: null,
          startedAt: "2026-08-20T10:00:00.000Z",
          finishedAt: "2026-08-20T12:00:00.000Z",
          finishedObservation: null,
          error: "Attempt still not finished after 24 hours (poked 47 times)",
          pokeCount: 47,
          lastPokedAt: "2026-08-20T11:30:00.000Z",
          resumedAt: null,
          isMaterial: null,
          closureNotice: null,
        },
      ],
    });
    const decision = await decide(task, null, noDiffFetch);
    assert.equal(decision.kind, "fail");
    assert.match((decision as { reason: string }).reason, /not finished after 24 hours \(poked 47 times\)/);
  });
});

describe("decide: rules 2-3 (PR/MR no longer open)", () => {
  it("rule 2: marks the task merged when the PR/MR is merged", async () => {
    assert.deepEqual(await decide(makeLinkedTask(), makeReviewRequest({ state: "merged" }), noDiffFetch), {
      kind: "mark_merged",
    });
  });

  it("rule 3: fails when the PR/MR was closed without merging", async () => {
    const decision = await decide(makeLinkedTask(), makeReviewRequest({ state: "closed" }), noDiffFetch);
    assert.equal(decision.kind, "fail");
  });
});

describe("decide: unusable PR/MR bodies", () => {
  for (const placeholder of ["@-", "@", "-", " @- "]) {
    it(`fails when the description is the stdin placeholder ${JSON.stringify(placeholder)}`, async () => {
      const decision = await decide(
        makeLinkedTask(),
        makeReviewRequest({ body: placeholder }),
        noDiffFetch,
      );
      assert.equal(decision.kind, "fail");
      assert.match((decision as { reason: string }).reason, /stdin placeholder/);
      assert.match((decision as { reason: string }).reason, /description/);
    });
  }

  it("fails when the description is missing entirely", async () => {
    const decision = await decide(makeLinkedTask(), makeReviewRequest({ body: null }), noDiffFetch);
    assert.equal(decision.kind, "fail");
    assert.match((decision as { reason: string }).reason, /empty description/);
  });

  it("fails when the description is only whitespace", async () => {
    const decision = await decide(makeLinkedTask(), makeReviewRequest({ body: " \n " }), noDiffFetch);
    assert.equal(decision.kind, "fail");
    assert.match((decision as { reason: string }).reason, /empty description/);
  });

  it("fails when a comment on the PR/MR is a stdin placeholder", async () => {
    const decision = await decide(
      makeLinkedTask(),
      makeReviewRequest({ hasPlaceholderComment: true }),
      noDiffFetch,
    );
    assert.equal(decision.kind, "fail");
    assert.match((decision as { reason: string }).reason, /comment/);
    assert.match((decision as { reason: string }).reason, /stdin placeholder/);
  });

  it("tells the operator to fix the body by hand and resume", async () => {
    const decision = await decide(makeLinkedTask(), makeReviewRequest({ body: "@-" }), noDiffFetch);
    assert.match((decision as { reason: string }).reason, /Fix it by hand, then resume the task\./);
  });

  it("leaves a description that merely mentions a placeholder alone", async () => {
    const decision = await decide(
      makeLinkedTask({ lastReviewedSha: "abc123" }),
      makeReviewRequest({ body: "Pass the body with `@-` only to `gh api`" }),
      noDiffFetch,
    );
    assert.equal(decision.kind, "noop");
  });

  it("still marks a merged PR/MR merged, whatever its body looks like", async () => {
    assert.deepEqual(
      await decide(makeLinkedTask(), makeReviewRequest({ state: "merged", body: "@-" }), noDiffFetch),
      { kind: "mark_merged" },
    );
  });

  it("checks the body before spawning any agent, so no work is wasted on a broken PR/MR", async () => {
    const decision = await decide(
      makeLinkedTask(),
      makeReviewRequest({ body: "@-", ciState: "failed", hasUnresolvedComments: true }),
      noDiffFetch,
    );
    assert.equal(decision.kind, "fail");
  });
});

describe("decide: rules 4-5 (CI)", () => {
  it("rule 4: waits while CI is pending", async () => {
    assert.deepEqual(await decide(makeLinkedTask(), makeReviewRequest({ ciState: "pending" }), noDiffFetch), {
      kind: "noop",
      phase: "waiting_ci",
    });
  });

  it("rule 4: waits while CI is running", async () => {
    assert.deepEqual(await decide(makeLinkedTask(), makeReviewRequest({ ciState: "running" }), noDiffFetch), {
      kind: "noop",
      phase: "waiting_ci",
    });
  });

  it("rule 4: rebases eagerly instead of waiting on CI when behind without conflicts", async () => {
    assert.deepEqual(
      await decide(makeLinkedTask(), makeReviewRequest({ ciState: "pending", needsRebase: true }), noDiffFetch),
      {
        kind: "spawn",
        step: "rebase",
        headShaBefore: "abc123",
        diffHashBefore: null,
      },
    );
  });

  it("rule 4: rebases eagerly via the forge API on GitLab while CI is running", async () => {
    const task = makeLinkedTask({ repoSource: "gitlab" });
    assert.deepEqual(
      await decide(
        task,
        makeReviewRequest({ ciState: "running", needsRebase: true, kind: "merge_request" }),
        noDiffFetch,
      ),
      { kind: "forge_rebase", headSha: "abc123" },
    );
  });

  it("rule 4: rebases eagerly instead of waiting on CI when conflicted", async () => {
    assert.deepEqual(
      await decide(makeLinkedTask(), makeReviewRequest({ ciState: "running", hasConflicts: true }), noDiffFetch),
      {
        kind: "spawn",
        step: "rebase",
        headShaBefore: "abc123",
        diffHashBefore: null,
      },
    );
  });

  it("rule 4: keeps waiting on CI while mergeability is still unknown", async () => {
    assert.deepEqual(
      await decide(
        makeLinkedTask(),
        makeReviewRequest({ ciState: "pending", needsRebase: true, mergeStateKnown: false }),
        noDiffFetch,
      ),
      { kind: "noop", phase: "waiting_ci" },
    );
  });

  it("rule 5: spawns a fix_ci agent when CI failed", async () => {
    assert.deepEqual(await decide(makeLinkedTask(), makeReviewRequest({ ciState: "failed" }), noDiffFetch), {
      kind: "spawn",
      step: "fix_ci",
      headShaBefore: "abc123",
      diffHashBefore: null,
    });
  });

  it("rule 5: failed CI still routes to fix_ci, not an eager rebase", async () => {
    assert.deepEqual(
      await decide(makeLinkedTask(), makeReviewRequest({ ciState: "failed", needsRebase: true }), noDiffFetch),
      {
        kind: "spawn",
        step: "fix_ci",
        headShaBefore: "abc123",
        diffHashBefore: null,
      },
    );
  });

  it("rule 5 outranks unknown merge state", async () => {
    const decision = await decide(
      makeLinkedTask(),
      makeReviewRequest({ ciState: "failed", mergeStateKnown: false }),
      noDiffFetch,
    );
    assert.deepEqual(decision, {
      kind: "spawn",
      step: "fix_ci",
      headShaBefore: "abc123",
      diffHashBefore: null,
    });
  });

  it("a repo with no CI falls through to the later rules", async () => {
    const decision = await decide(
      makeLinkedTask(),
      makeReviewRequest({ ciState: "none", headSha: "def456" }),
      changedDiff(),
    );
    assert.deepEqual(decision, {
      kind: "spawn",
      step: "review",
      headShaBefore: "def456",
      diffHashBefore: CHANGED_DIFF,
    });
  });
});

describe("decide: unknown merge state", () => {
  it("waits until the forge has computed mergeability", async () => {
    assert.deepEqual(
      await decide(makeLinkedTask(), makeReviewRequest({ mergeStateKnown: false }), noDiffFetch),
      { kind: "noop", phase: "waiting_ci" },
    );
  });

  for (const stale of ["spawning", "agent_running", "rebasing"] as const) {
    it(`replaces a stale '${stale}' label while it waits`, async () => {
      const decision = await decide(makeLinkedTask({ phase: stale }), makeReviewRequest({ mergeStateKnown: false }), noDiffFetch);
      assert.deepEqual(decision, { kind: "noop", phase: "waiting_ci" });
    });
  }

  for (const kept of ["waiting_approval", "waiting_release"] as const) {
    it(`keeps a task in '${kept}' there while it waits`, async () => {
      const decision = await decide(makeLinkedTask({ phase: kept }), makeReviewRequest({ mergeStateKnown: false }), noDiffFetch);
      assert.deepEqual(decision, { kind: "noop", phase: kept });
    });
  }
});

describe("decide: the outcome of a requested forge rebase", () => {
  const REQUESTED_AT = "2026-08-20T11:59:00.000Z";
  const requested = (overrides: Partial<Task> = {}) =>
    makeLinkedTask({ repoSource: "gitlab", forgeRebase: { headSha: "abc123", requestedAt: REQUESTED_AT }, ...overrides });
  const behind = (overrides: Partial<RepoReviewRequest> = {}) =>
    makeReviewRequest({ kind: "merge_request", needsRebase: true, ...overrides });
  const at = (now: Date): StackContext => ({ ...STANDALONE_STACK, now: () => now });
  const REBASING = { kind: "noop", phase: "rebasing" };
  const REBASE_AGENT = { kind: "spawn", step: "rebase", headShaBefore: "abc123", diffHashBefore: null };
  const timeoutAt = new Date(Date.parse(REQUESTED_AT) + FORGE_REBASE_TIMEOUT_MS);

  it("requests the rebase when none was requested for this head", async () => {
    const task = makeLinkedTask({ repoSource: "gitlab" });
    assert.deepEqual(await decide(task, behind(), noDiffFetch, at(NOW)), { kind: "forge_rebase", headSha: "abc123" });
  });

  it("does not request it again while the forge reports the rebase in progress", async () => {
    assert.deepEqual(await decide(requested(), behind({ rebaseInProgress: true }), noDiffFetch, at(NOW)), REBASING);
  });

  it("keeps waiting on an in-progress rebase past the timeout and past a leftover error", async () => {
    const reviewRequest = behind({ rebaseInProgress: true, rebaseError: "Rebase failed" });
    assert.deepEqual(await decide(requested(), reviewRequest, noDiffFetch, at(timeoutAt)), REBASING);
  });

  it("does not request it again while the outcome is not yet known", async () => {
    assert.deepEqual(await decide(requested(), behind(), noDiffFetch, at(NOW)), REBASING);
  });

  it("waits on the requested rebase while CI is still running", async () => {
    assert.deepEqual(await decide(requested(), behind({ ciState: "running" }), noDiffFetch, at(NOW)), REBASING);
  });

  it("sends a rebase agent when the forge reports that the rebase failed", async () => {
    const reviewRequest = behind({ rebaseError: "Rebase failed: Rebase locally, resolve all conflicts, then push the branch." });
    assert.deepEqual(await decide(requested(), reviewRequest, noDiffFetch, at(NOW)), REBASE_AGENT);
  });

  it("does not trust a rebase error on a head it never asked the forge to rebase", async () => {
    const task = requested({ forgeRebase: { headSha: "older000", requestedAt: REQUESTED_AT } });
    const reviewRequest = behind({ rebaseError: "Rebase failed" });
    assert.deepEqual(await decide(task, reviewRequest, noDiffFetch, at(NOW)), { kind: "forge_rebase", headSha: "abc123" });
    assert.deepEqual(await decide(makeLinkedTask({ repoSource: "gitlab" }), reviewRequest, noDiffFetch, at(NOW)), {
      kind: "forge_rebase",
      headSha: "abc123",
    });
  });

  it("keeps waiting until just before the timeout", async () => {
    const justBefore = new Date(timeoutAt.getTime() - 1);
    assert.deepEqual(await decide(requested(), behind(), noDiffFetch, at(justBefore)), REBASING);
  });

  it("sends a rebase agent once the request is older than the timeout and the head has not moved", async () => {
    assert.deepEqual(await decide(requested(), behind(), noDiffFetch, at(timeoutAt)), REBASE_AGENT);
  });

  it("requests a fresh forge rebase once the head has moved and the MR is behind again", async () => {
    const reviewRequest = behind({ headSha: "def456", rebaseError: "Rebase failed" });
    assert.deepEqual(await decide(requested(), reviewRequest, noDiffFetch, at(timeoutAt)), {
      kind: "forge_rebase",
      headSha: "def456",
    });
  });

  it("applies to a GitHub release candidate too", async () => {
    const releaseCandidate = { enteredAt: REQUESTED_AT, state: "pending" as const, verified: null, landing: null, releasing: null };
    const task = requested({ repoSource: "github", releaseCandidate });
    const reviewRequest = makeReviewRequest({ needsRebase: true });
    const stack = { ...at(NOW), position: "bottom" as const, desiredBase: "main" };
    assert.deepEqual(await decide(task, reviewRequest, noDiffFetch, stack), REBASING);
    assert.deepEqual(await decide(task, reviewRequest, noDiffFetch, { ...stack, now: () => timeoutAt }), REBASE_AGENT);
  });

  it("fails the task once the rebase agents it fell back to hit their spawn cap", async () => {
    const task = requested({
      attemptsByStep: { create_issue: 0, implement: 1, fix_ci: 0, rebase: PER_STEP_SPAWN_CAP, review: 0, address_comments: 0 },
    });
    const decision = await decide(task, behind({ rebaseError: "Rebase failed" }), noDiffFetch, at(NOW));
    assert.equal(decision.kind, "fail");
    assert.match(decision.kind === "fail" ? decision.reason : "", /Step 'rebase' hit its spawn cap/);
  });

  it("still holds for a draining release and for an unsettled parent before looking at the outcome", async () => {
    const reviewRequest = behind({ rebaseError: "Rebase failed" });
    assert.deepEqual(await decide(requested(), reviewRequest, noDiffFetch, { ...at(timeoutAt), releaseInProgress: true }), {
      kind: "noop",
      phase: "waiting_release",
    });
    assert.deepEqual(await decide(requested(), reviewRequest, noDiffFetch, { ...at(timeoutAt), parentSettled: false }), {
      kind: "noop",
      phase: "waiting_release",
    });
  });
});

describe("decide: rules 6-7 (divergence and conflicts)", () => {
  it("rule 6: rebases via the forge API on GitLab when behind without conflicts", async () => {
    const task = makeLinkedTask({ repoSource: "gitlab" });
    assert.deepEqual(
      await decide(task, makeReviewRequest({ needsRebase: true, kind: "merge_request" }), noDiffFetch),
      { kind: "forge_rebase", headSha: "abc123" },
    );
  });

  it("rule 6: spawns a rebase agent on GitHub when behind without conflicts", async () => {
    assert.deepEqual(await decide(makeLinkedTask(), makeReviewRequest({ needsRebase: true }), noDiffFetch), {
      kind: "spawn",
      step: "rebase",
      headShaBefore: "abc123",
      diffHashBefore: null,
    });
  });

  it("rule 7: spawns a rebase agent on conflicts", async () => {
    assert.deepEqual(await decide(makeLinkedTask(), makeReviewRequest({ hasConflicts: true }), noDiffFetch), {
      kind: "spawn",
      step: "rebase",
      headShaBefore: "abc123",
      diffHashBefore: null,
    });
  });

  it("rule 7: conflicts route to the rebase agent even on GitLab and even when also behind", async () => {
    const task = makeLinkedTask({ repoSource: "gitlab" });
    const decision = await decide(
      task,
      makeReviewRequest({ needsRebase: true, hasConflicts: true }),
      noDiffFetch,
    );
    assert.deepEqual(decision, {
      kind: "spawn",
      step: "rebase",
      headShaBefore: "abc123",
      diffHashBefore: null,
    });
  });
});

describe("decide: rules 8-11 (review, comments, approval, merge)", () => {
  it("rule 8: spawns a review agent when the head has never been reviewed", async () => {
    assert.deepEqual(
      await decide(makeLinkedTask(), makeReviewRequest({ headSha: "abc123" }), changedDiff()),
      {
        kind: "spawn",
        step: "review",
        headShaBefore: "abc123",
        diffHashBefore: CHANGED_DIFF,
      },
    );
  });

  it("rule 8: spawns a review agent when the head moved and the diff changed with it", async () => {
    const task = makeLinkedTask({ lastReviewedSha: "abc123", lastReviewedDiffHash: REVIEWED_DIFF });
    assert.deepEqual(await decide(task, makeReviewRequest({ headSha: "def456" }), changedDiff()), {
      kind: "spawn",
      step: "review",
      headShaBefore: "def456",
      diffHashBefore: CHANGED_DIFF,
    });
  });

  it("rule 8: marks the rewritten head reviewed when the diff is unchanged", async () => {
    const task = makeLinkedTask({ lastReviewedSha: "abc123", lastReviewedDiffHash: REVIEWED_DIFF });
    const stub = diffHash(REVIEWED_DIFF);
    assert.deepEqual(await decide(task, makeReviewRequest({ headSha: "def456" }), stub.fetch), {
      kind: "mark_reviewed",
      headSha: "def456",
      diffHash: REVIEWED_DIFF,
    });
    assert.equal(stub.calls(), 1);
  });

  it("rule 8: reviews a rewritten head that has no recorded diff to compare against", async () => {
    const task = makeLinkedTask({ lastReviewedSha: "abc123", lastReviewedDiffHash: null });
    const decision = await decide(task, makeReviewRequest({ headSha: "def456" }), changedDiff());
    assert.deepEqual(decision, {
      kind: "spawn",
      step: "review",
      headShaBefore: "def456",
      diffHashBefore: CHANGED_DIFF,
    });
  });

  it("rule 8: reviews a rewritten head whose diff could not be hashed", async () => {
    const task = makeLinkedTask({ lastReviewedSha: "abc123", lastReviewedDiffHash: REVIEWED_DIFF });
    const decision = await decide(task, makeReviewRequest({ headSha: "def456" }), async () => null);
    assert.deepEqual(decision, {
      kind: "spawn",
      step: "review",
      headShaBefore: "def456",
      diffHashBefore: null,
    });
  });

  it("rule 8: reviews a rewritten head when neither diff could be hashed", async () => {
    const task = makeLinkedTask({ lastReviewedSha: "abc123", lastReviewedDiffHash: null });
    const decision = await decide(task, makeReviewRequest({ headSha: "def456" }), async () => null);
    assert.deepEqual(decision, {
      kind: "spawn",
      step: "review",
      headShaBefore: "def456",
      diffHashBefore: null,
    });
  });

  it("rule 8: does not fetch the diff when the head SHA is unchanged", async () => {
    const stub = diffHash(REVIEWED_DIFF);
    const task = makeLinkedTask({ lastReviewedSha: "abc123", lastReviewedDiffHash: REVIEWED_DIFF });
    assert.deepEqual(await decide(task, makeReviewRequest({ headSha: "abc123" }), stub.fetch), {
      kind: "noop",
      phase: "waiting_approval",
    });
    assert.equal(stub.calls(), 0);
  });

  it("rule 9: spawns an address_comments agent when reviewed but comments are unresolved", async () => {
    const task = makeLinkedTask({ lastReviewedSha: "abc123" });
    assert.deepEqual(
      await decide(task, makeReviewRequest({ hasUnresolvedComments: true }), noDiffFetch),
      {
        kind: "spawn",
        step: "address_comments",
        headShaBefore: "abc123",
        diffHashBefore: null,
      },
    );
  });

  it("rule 10: waits for a human when reviewed, comment-free, and unapproved", async () => {
    const task = makeLinkedTask({ lastReviewedSha: "abc123" });
    assert.deepEqual(await decide(task, makeReviewRequest(), noDiffFetch), {
      kind: "noop",
      phase: "waiting_approval",
    });
  });

  it("rule 11: records a human approval the first time it is seen", async () => {
    const task = makeLinkedTask({ lastReviewedSha: "abc123", lastReviewedDiffHash: REVIEWED_DIFF });
    assert.deepEqual(await decide(task, makeReviewRequest({ humanApprovedAt: "2026-08-20T10:00:00.000Z" }), noDiffFetch), {
      kind: "record_approval",
      headSha: "abc123",
      diffHash: REVIEWED_DIFF,
    });
  });

  it("rule 11: merges once a human approval of the current head is recorded", async () => {
    const task = makeLinkedTask({
      lastReviewedSha: "abc123",
      approval: { approvedAt: "2026-08-20T11:00:00.000Z", headSha: "abc123", diffHash: REVIEWED_DIFF, carriesTo: null, rebasingFrom: null },
    });
    assert.deepEqual(await decide(task, makeReviewRequest({ humanApprovedAt: "2026-08-20T10:00:00.000Z" }), noDiffFetch), {
      kind: "merge",
    });
  });
});

describe("decide: approvals stored in CRC", () => {
  const APPROVED_AT = "2026-08-20T11:00:00.000Z";

  function approvedTask(headSha: string, overrides: Partial<Task> = {}, carriesTo: string | null = null): Task {
    return makeLinkedTask({
      lastReviewedSha: "def456",
      lastReviewedDiffHash: CHANGED_DIFF,
      approval: { approvedAt: APPROVED_AT, headSha, diffHash: REVIEWED_DIFF, carriesTo, rebasingFrom: null },
      ...overrides,
    });
  }

  const resetHead = makeReviewRequest({ headSha: "def456", humanApprovedAt: null });

  it("re-records an approval the forge reports for a new head", async () => {
    const task = approvedTask("abc123");
    assert.deepEqual(await decide(task, makeReviewRequest({ headSha: "def456", humanApprovedAt: "2026-08-20T10:00:00.000Z" }), noDiffFetch), {
      kind: "record_approval",
      headSha: "def456",
      diffHash: CHANGED_DIFF,
    });
  });

  it("carries an approval onto the head a non-material change pushed after the forge reset it", async () => {
    const task = approvedTask("abc123", {}, "def456");
    assert.deepEqual(await decide(task, resetHead, noDiffFetch), {
      kind: "pin_approval",
      headSha: "def456",
      diffHash: CHANGED_DIFF,
    });
  });

  it("revokes an approval when the head moved past the one it carries to and the diff changed", async () => {
    const task = approvedTask("abc123", {}, "nitfix999");
    assert.deepEqual(await decide(task, resetHead, noDiffFetch), { kind: "revoke_approval" });
  });

  it("carries an approval onto a new head whose diff is identical to the approved one", async () => {
    const task = approvedTask("abc123", { lastReviewedDiffHash: REVIEWED_DIFF });
    assert.deepEqual(await decide(task, resetHead, noDiffFetch), {
      kind: "pin_approval",
      headSha: "def456",
      diffHash: REVIEWED_DIFF,
    });
  });

  it("revokes an approval when an unexplained push changed the diff", async () => {
    const task = approvedTask("abc123");
    assert.deepEqual(await decide(task, resetHead, noDiffFetch), { kind: "revoke_approval" });
  });

  it("revokes an approval when neither diff could be hashed", async () => {
    const task = approvedTask("abc123", {
      lastReviewedDiffHash: null,
      approval: { approvedAt: APPROVED_AT, headSha: "abc123", diffHash: null, carriesTo: null, rebasingFrom: null },
    });
    assert.deepEqual(await decide(task, resetHead, noDiffFetch), { kind: "revoke_approval" });
  });

  it("revokes an approval the human withdrew on the forge without the head moving", async () => {
    const task = approvedTask("def456");
    assert.deepEqual(await decide(task, resetHead, noDiffFetch), { kind: "revoke_approval" });
  });

  it("still waits for CI before merging with a stored approval", async () => {
    const task = approvedTask("abc123", {}, "def456");
    assert.deepEqual(
      await decide(task, makeReviewRequest({ headSha: "def456", ciState: "running" }), noDiffFetch),
      { kind: "noop", phase: "waiting_ci" },
    );
  });

  it("still fixes failing CI before merging with a stored approval", async () => {
    const task = approvedTask("abc123", {}, "def456");
    const decision = await decide(task, makeReviewRequest({ headSha: "def456", ciState: "failed" }), noDiffFetch);
    assert.equal(decision.kind, "spawn");
    assert.equal((decision as { step: string }).step, "fix_ci");
  });

  it("still reviews a changed head before carrying a stored approval onto it", async () => {
    const task = approvedTask("abc123", { lastReviewedSha: "abc123", lastReviewedDiffHash: REVIEWED_DIFF });
    assert.deepEqual(await decide(task, makeReviewRequest({ headSha: "def456" }), changedDiff()), {
      kind: "spawn",
      step: "review",
      headShaBefore: "def456",
      diffHashBefore: CHANGED_DIFF,
    });
  });

  it("still addresses unresolved threads before merging with a stored approval", async () => {
    const task = approvedTask("abc123", {}, "def456");
    const decision = await decide(
      task,
      makeReviewRequest({ headSha: "def456", hasUnresolvedComments: true }),
      noDiffFetch,
    );
    assert.equal(decision.kind, "spawn");
    assert.equal((decision as { step: string }).step, "address_comments");
  });

  it("still rebases before merging with a stored approval", async () => {
    const task = approvedTask("abc123", { repoSource: "gitlab" });
    assert.deepEqual(
      await decide(task, makeReviewRequest({ headSha: "def456", needsRebase: true }), noDiffFetch),
      { kind: "forge_rebase", headSha: "def456" },
    );
  });

  it("ignores a forge approval given before CRC last cancelled the stored approval", async () => {
    const task = makeLinkedTask({
      lastReviewedSha: "abc123",
      lastReviewedDiffHash: REVIEWED_DIFF,
      approvalCancelledAt: "2026-08-20T12:00:00.000Z",
    });
    assert.deepEqual(
      await decide(task, makeReviewRequest({ humanApprovedAt: "2026-08-20T11:00:00.000Z" }), noDiffFetch),
      { kind: "noop", phase: "waiting_approval" },
    );
  });

  it("records a forge approval given after CRC last cancelled the stored approval", async () => {
    const task = makeLinkedTask({
      lastReviewedSha: "abc123",
      lastReviewedDiffHash: REVIEWED_DIFF,
      approvalCancelledAt: "2026-08-20T12:00:00.000Z",
    });
    assert.deepEqual(
      await decide(task, makeReviewRequest({ humanApprovedAt: "2026-08-20T12:30:00.000Z" }), noDiffFetch),
      { kind: "record_approval", headSha: "abc123", diffHash: REVIEWED_DIFF },
    );
  });
});

describe("decide: spawn caps", () => {
  it("fails instead of spawning fix_ci a fourth time", async () => {
    const task = makeLinkedTask({
      attemptsByStep: {
        create_issue: 0,
        implement: 1,
        fix_ci: PER_STEP_SPAWN_CAP,
        rebase: 0,
        review: 0,
        address_comments: 0,
      },
    });
    const decision = await decide(task, makeReviewRequest({ ciState: "failed" }), noDiffFetch);
    assert.equal(decision.kind, "fail");
  });

  it("fails instead of spawning rebase past its cap", async () => {
    const task = makeLinkedTask({
      attemptsByStep: {
        create_issue: 0,
        implement: 1,
        fix_ci: 0,
        rebase: PER_STEP_SPAWN_CAP,
        review: 0,
        address_comments: 0,
      },
    });
    const decision = await decide(task, makeReviewRequest({ hasConflicts: true }), noDiffFetch);
    assert.equal(decision.kind, "fail");
  });

  it("review and address_comments are not per-step capped", async () => {
    const task = makeLinkedTask({
      attemptsByStep: {
        create_issue: 0,
        implement: 1,
        fix_ci: 0,
        rebase: 0,
        review: PER_STEP_SPAWN_CAP + 2,
        address_comments: 0,
      },
    });
    const decision = await decide(task, makeReviewRequest({ headSha: "def456" }), changedDiff());
    assert.deepEqual(decision, {
      kind: "spawn",
      step: "review",
      headShaBefore: "def456",
      diffHashBefore: CHANGED_DIFF,
    });
  });

  it("fails any spawn once the total cap is reached", async () => {
    const task = makeLinkedTask({
      attemptsByStep: {
        create_issue: 0,
        implement: 1,
        fix_ci: 0,
        rebase: 0,
        review: 6,
        address_comments: TOTAL_SPAWN_CAP - 7,
      },
    });
    const decision = await decide(task, makeReviewRequest({ headSha: "def456" }), changedDiff());
    assert.equal(decision.kind, "fail");
  });

  it("an unchanged diff carries the review forward instead of burning the last spawn", async () => {
    const task = makeLinkedTask({
      lastReviewedSha: "abc123",
      lastReviewedDiffHash: REVIEWED_DIFF,
      attemptsByStep: {
        create_issue: 0,
        implement: 1,
        fix_ci: 0,
        rebase: 0,
        review: 6,
        address_comments: TOTAL_SPAWN_CAP - 7,
      },
    });
    const decision = await decide(task, makeReviewRequest({ headSha: "def456" }), diffHash(REVIEWED_DIFF).fetch);
    assert.deepEqual(decision, { kind: "mark_reviewed", headSha: "def456", diffHash: REVIEWED_DIFF });
  });
});

function totalAttemptsOf(task: Task): number {
  return Object.values(task.attemptsByStep).reduce((sum, count) => sum + count, 0);
}

function reviewCycleAttempts(cycles: number): TaskAttempt[] {
  const attempts: TaskAttempt[] = [makeAttempt({ step: "implement" })];
  for (let i = 0; i < cycles; i++) {
    attempts.push(makeAttempt({ step: "review" }), makeAttempt({ step: "address_comments" }));
  }
  return attempts;
}

function cyclingTask(cycles: number, overrides: Partial<Task> = {}): Task {
  const attempts = reviewCycleAttempts(cycles);
  return makeLinkedTask({
    attempts,
    attemptsByStep: {
      create_issue: 0,
      implement: 1,
      fix_ci: 0,
      rebase: 0,
      review: cycles,
      address_comments: cycles,
    },
    ...overrides,
  });
}

describe("decide: review/address_comments cycle cap", () => {
  it("keeps cycling while under the cap", async () => {
    const task = cyclingTask(REVIEW_CYCLE_CAP - 1);
    assert.deepEqual(await decide(task, makeReviewRequest({ headSha: "def456" }), changedDiff()), {
      kind: "spawn",
      step: "review",
      headShaBefore: "def456",
      diffHashBefore: CHANGED_DIFF,
    });
  });

  it("still verifies the final fix round, spawning the confirming review at the cap", async () => {
    const task = cyclingTask(REVIEW_CYCLE_CAP);
    assert.deepEqual(await decide(task, makeReviewRequest({ headSha: "def456" }), changedDiff()), {
      kind: "spawn",
      step: "review",
      headShaBefore: "def456",
      diffHashBefore: CHANGED_DIFF,
    });
  });

  it("fails instead of spawning yet another address_comments once the cap is reached", async () => {
    const task = cyclingTask(REVIEW_CYCLE_CAP, { lastReviewedSha: "abc123" });
    const decision = await decide(task, makeReviewRequest({ hasUnresolvedComments: true }), noDiffFetch);
    assert.equal(decision.kind, "fail");
    assert.match((decision as { reason: string }).reason, /cycled 3 times/);
  });

  it("fails well before the total spawn cap, with a reason naming the cycle and the way out", async () => {
    const task = cyclingTask(REVIEW_CYCLE_CAP, { lastReviewedSha: "abc123" });
    const decision = await decide(task, makeReviewRequest({ hasUnresolvedComments: true }), noDiffFetch);
    assert.equal(decision.kind, "fail");
    const reason = (decision as { reason: string }).reason;
    assert.doesNotMatch(reason, /total spawn cap/);
    assert.match(reason, /Review and comment-addressing/);
    assert.match(reason, /resume the task/);
    assert.ok(totalAttemptsOf(task) < TOTAL_SPAWN_CAP);
  });

  it("does not count address_comments attempts that failed", async () => {
    const task = cyclingTask(REVIEW_CYCLE_CAP, { lastReviewedSha: "abc123" });
    const lastFix = task.attempts[task.attempts.length - 1];
    lastFix.error = "Attempt still not finished after 24 hours (poked 47 times)";
    assert.deepEqual(
      await decide(task, makeReviewRequest({ hasUnresolvedComments: true }), noDiffFetch),
      {
        kind: "spawn",
        step: "address_comments",
        headShaBefore: "abc123",
        diffHashBefore: null,
      },
    );
  });

  it("does not cap a comment round on a PR/MR the reviewer already declared ready", async () => {
    const task = cyclingTask(REVIEW_CYCLE_CAP, { lastReviewedSha: "abc123", phase: "waiting_approval" });
    assert.deepEqual(
      await decide(task, makeReviewRequest({ hasUnresolvedComments: true }), noDiffFetch),
      {
        kind: "spawn",
        step: "address_comments",
        headShaBefore: "abc123",
        diffHashBefore: null,
      },
    );
  });

  it("resuming a failed task clears the cycle, since only attempts since the resume count", async () => {
    const task = cyclingTask(REVIEW_CYCLE_CAP, { lastReviewedSha: "abc123" });
    task.attemptsByStep = { create_issue: 0, implement: 0, fix_ci: 0, rebase: 0, review: 0, address_comments: 0 };
    assert.deepEqual(
      await decide(task, makeReviewRequest({ hasUnresolvedComments: true }), noDiffFetch),
      {
        kind: "spawn",
        step: "address_comments",
        headShaBefore: "abc123",
        diffHashBefore: null,
      },
    );
  });

  it("only counts the trailing run, so an intervening step resets the cycle", async () => {
    const task = cyclingTask(REVIEW_CYCLE_CAP, { lastReviewedSha: "abc123" });
    task.attempts.push(makeAttempt({ step: "fix_ci" }));
    task.attemptsByStep.fix_ci = 1;
    assert.deepEqual(
      await decide(task, makeReviewRequest({ hasUnresolvedComments: true }), noDiffFetch),
      {
        kind: "spawn",
        step: "address_comments",
        headShaBefore: "abc123",
        diffHashBefore: null,
      },
    );
  });

  it("does not cap steps outside the cycle", async () => {
    const task = cyclingTask(REVIEW_CYCLE_CAP);
    assert.deepEqual(await decide(task, makeReviewRequest({ hasConflicts: true }), noDiffFetch), {
      kind: "spawn",
      step: "rebase",
      headShaBefore: "abc123",
      diffHashBefore: null,
    });
  });

  it("back-to-back reviews with no comments addressed do not count as cycles", async () => {
    const task = makeLinkedTask({
      lastReviewedSha: "abc123",
      attempts: [
        makeAttempt({ step: "implement" }),
        makeAttempt({ step: "review" }),
        makeAttempt({ step: "review" }),
        makeAttempt({ step: "review" }),
        makeAttempt({ step: "review" }),
      ],
      attemptsByStep: { create_issue: 0, implement: 1, fix_ci: 0, rebase: 0, review: 4, address_comments: 0 },
    });
    assert.deepEqual(
      await decide(task, makeReviewRequest({ hasUnresolvedComments: true }), noDiffFetch),
      {
        kind: "spawn",
        step: "address_comments",
        headShaBefore: "abc123",
        diffHashBefore: null,
      },
    );
  });
});

describe("completedReviews", () => {
  it("is zero for a task that has not been reviewed", () => {
    assert.equal(completedReviews(makeLinkedTask({ attempts: [makeAttempt({ step: "implement" })] })), 0);
  });

  it("counts successful review attempts, not address_comments, rebase or fix_ci ones", () => {
    const task = makeLinkedTask({
      attempts: [
        makeAttempt({ step: "implement" }),
        makeAttempt({ step: "review" }),
        makeAttempt({ step: "address_comments" }),
        makeAttempt({ step: "rebase" }),
        makeAttempt({ step: "fix_ci" }),
        makeAttempt({ step: "review" }),
      ],
      attemptsByStep: { create_issue: 0, implement: 1, fix_ci: 1, rebase: 1, review: 2, address_comments: 1 },
    });
    assert.equal(completedReviews(task), 2);
  });

  it("ignores review attempts that errored", () => {
    const task = makeLinkedTask({
      attempts: [
        makeAttempt({ step: "implement" }),
        makeAttempt({ step: "review", error: "Agent container exited unexpectedly" }),
        makeAttempt({ step: "review" }),
      ],
      attemptsByStep: { create_issue: 0, implement: 1, fix_ci: 0, rebase: 0, review: 2, address_comments: 0 },
    });
    assert.equal(completedReviews(task), 1);
  });

  it("ignores review attempts made before the last resume", () => {
    const task = makeLinkedTask({
      attempts: [
        makeAttempt({ step: "implement" }),
        makeAttempt({ step: "review" }),
        makeAttempt({ step: "address_comments" }),
        makeAttempt({ step: "review" }),
        makeAttempt({ step: "address_comments" }),
        makeAttempt({ step: "review" }),
      ],
      attemptsByStep: { create_issue: 0, implement: 0, fix_ci: 0, rebase: 0, review: 1, address_comments: 0 },
    });
    assert.equal(completedReviews(task), 1);
  });

  it("does not reset after a rebase", () => {
    const task = makeLinkedTask({
      attempts: [makeAttempt({ step: "implement" }), makeAttempt({ step: "review" }), makeAttempt({ step: "rebase" })],
      attemptsByStep: { create_issue: 0, implement: 1, fix_ci: 0, rebase: 1, review: 1, address_comments: 0 },
    });
    assert.equal(completedReviews(task), 1);
  });
});

describe("NIT_THREAD_REVIEW_LIMIT", () => {
  it("sits below the review cycle cap so nit threads cannot exhaust it", () => {
    assert.ok(NIT_THREAD_REVIEW_LIMIT < REVIEW_CYCLE_CAP);
    assert.ok(NIT_THREAD_REVIEW_LIMIT > 0);
  });
});

describe("decide: multi-stage tasks", () => {
  const firstStage = {
    reviewRequest: { id: "11", url: "https://github.com/acme/widgets/pull/11", sourceBranch: "first" },
    startedAt: "2026-08-20T08:00:00.000Z",
    mergedAt: "2026-08-20T09:00:00.000Z",
    firstAttemptIndex: 0,
    attemptCount: 4,
  };
  const exhaustedStageAttempts: TaskAttempt[] = [
    makeAttempt({ step: "implement", finishedAt: "2026-08-20T08:30:00.000Z", error: "earlier stage failure" }),
    makeAttempt({ step: "fix_ci", finishedAt: "2026-08-20T08:40:00.000Z" }),
    makeAttempt({ step: "fix_ci", finishedAt: "2026-08-20T08:50:00.000Z" }),
    makeAttempt({ step: "fix_ci", finishedAt: "2026-08-20T08:55:00.000Z" }),
  ];

  it("refuses to decide a task that is checking whether its work item closed", async () => {
    await assert.rejects(
      decide(makeLinkedTask({ phase: "checking_closure", mergedAt: "2026-08-20T09:00:00.000Z" }), makeReviewRequest({ state: "merged" }), noDiffFetch),
      /checking whether its work item closed/,
    );
  });

  it("spawns implement for a new stage even though an earlier stage already implemented", async () => {
    const task = makeTask({ completedStages: [firstStage], attempts: [...exhaustedStageAttempts] });
    assert.deepEqual(await decide(task, null, noDiffFetch), {
      kind: "spawn",
      step: "implement",
      headShaBefore: null,
      diffHashBefore: null,
    });
  });

  it("can spawn fix_ci again in a new stage after the previous stage used up its cap", async () => {
    assert.equal(exhaustedStageAttempts.filter((a) => a.step === "fix_ci").length, PER_STEP_SPAWN_CAP);
    const task = makeLinkedTask({
      completedStages: [firstStage],
      attempts: [...exhaustedStageAttempts, makeAttempt({ step: "implement", finishedAt: "2026-08-20T09:30:00.000Z" })],
      attemptsByStep: { create_issue: 0, implement: 1, fix_ci: 0, rebase: 0, review: 0, address_comments: 0 },
    });
    assert.deepEqual(await decide(task, makeReviewRequest({ ciState: "failed" }), noDiffFetch), {
      kind: "spawn",
      step: "fix_ci",
      headShaBefore: "abc123",
      diffHashBefore: null,
    });
  });

  it("reports the current stage's implement failure, not an earlier stage's", async () => {
    const task = makeTask({
      completedStages: [firstStage],
      attempts: [...exhaustedStageAttempts, makeAttempt({ step: "implement", finishedAt: "2026-08-20T09:30:00.000Z", error: "this stage's failure" })],
      attemptsByStep: { create_issue: 0, implement: 1, fix_ci: 0, rebase: 0, review: 0, address_comments: 0 },
    });
    const decision = await decide(task, null, noDiffFetch);
    assert.equal(decision.kind, "fail");
    assert.match(decision.kind === "fail" ? decision.reason : "", /this stage's failure/);
  });
});

describe("decide: a task attached to an existing PR/MR", () => {
  const attached = (): Task =>
    makeNewTask(
      "acme/widgets",
      "github",
      makeTask().configByStep,
      {
        workItem: makeTask().workItem!,
        reviewRequest: { id: "12", url: "https://github.com/acme/widgets/pull/12", sourceBranch: "feature" },
      },
      new Date("2026-08-20T10:00:00.000Z"),
    );

  it("waits for CI rather than implementing", async () => {
    assert.deepEqual(await decide(attached(), makeReviewRequest({ ciState: "running" }), noDiffFetch), {
      kind: "noop",
      phase: "waiting_ci",
    });
  });

  it("fixes failing CI", async () => {
    assert.deepEqual(await decide(attached(), makeReviewRequest({ ciState: "failed" }), noDiffFetch), {
      kind: "spawn",
      step: "fix_ci",
      headShaBefore: "abc123",
      diffHashBefore: null,
    });
  });

  it("rebases a conflicting PR/MR", async () => {
    assert.deepEqual(await decide(attached(), makeReviewRequest({ hasConflicts: true }), noDiffFetch), {
      kind: "spawn",
      step: "rebase",
      headShaBefore: "abc123",
      diffHashBefore: null,
    });
  });

  it("reviews a green, up-to-date PR/MR it has never reviewed", async () => {
    assert.deepEqual(await decide(attached(), makeReviewRequest(), changedDiff()), {
      kind: "spawn",
      step: "review",
      headShaBefore: "abc123",
      diffHashBefore: CHANGED_DIFF,
    });
  });

  it("never spawns implement or create_issue, whatever the forge state", async () => {
    const states = [
      makeReviewRequest(),
      makeReviewRequest({ ciState: "pending" }),
      makeReviewRequest({ ciState: "failed" }),
      makeReviewRequest({ ciState: "none" }),
      makeReviewRequest({ needsRebase: true }),
      makeReviewRequest({ mergeStateKnown: false }),
      makeReviewRequest({ hasUnresolvedComments: true }),
      makeReviewRequest({ humanApprovedAt: "2026-08-20T09:00:00.000Z" }),
    ];
    for (const state of states) {
      const decision = await decide(attached(), state, changedDiff());
      assert.ok(
        decision.kind !== "spawn" || (decision.step !== "implement" && decision.step !== "create_issue"),
        `${JSON.stringify(state)} led to ${JSON.stringify(decision)}`,
      );
    }
  });
});

describe("decide: release-candidate stack", () => {
  const APPROVED_AT = "2026-08-20T11:00:00.000Z";
  const candidate = { enteredAt: "2026-08-20T11:00:00.000Z", state: "pending" as const, verified: null, landing: null, releasing: null };

  function stackContext(overrides: Partial<StackContext> = {}): StackContext {
    return {
      position: "stacked",
      desiredBase: "parent-branch",
      parentSettled: true,
      releaseInProgress: false,
      mainTipSha: async () => "main-tip",
      sameTree: async () => false,
      mergesBySquash: async () => false,
      now: () => NOW,
      ...overrides,
    };
  }

  function reviewed(overrides: Partial<Task> = {}): Task {
    return makeLinkedTask({
      lastReviewedSha: "abc123",
      lastReviewedDiffHash: REVIEWED_DIFF,
      releaseCandidate: candidate,
      ...overrides,
    });
  }

  it("retargets a stacked PR/MR onto its parent's branch once the parent has settled", async () => {
    assert.deepEqual(await decide(reviewed(), makeReviewRequest(), noDiffFetch, stackContext()), {
      kind: "retarget",
      branch: "parent-branch",
    });
  });

  it("waits to retarget while the parent is still changing", async () => {
    assert.deepEqual(
      await decide(reviewed(), makeReviewRequest(), noDiffFetch, stackContext({ parentSettled: false })),
      { kind: "noop", phase: "waiting_release" },
    );
  });

  it("rebases a stacked GitHub PR through the forge instead of an agent", async () => {
    const reviewRequest = makeReviewRequest({ targetBranch: "parent-branch", needsRebase: true });
    assert.deepEqual(await decide(reviewed(), reviewRequest, noDiffFetch, stackContext()), {
      kind: "forge_rebase",
      headSha: "abc123",
    });
  });

  it("holds a stale stacked PR/MR back until its parent has settled", async () => {
    const reviewRequest = makeReviewRequest({ targetBranch: "parent-branch", needsRebase: true });
    assert.deepEqual(
      await decide(reviewed(), reviewRequest, noDiffFetch, stackContext({ parentSettled: false })),
      { kind: "noop", phase: "waiting_release" },
    );
  });

  it("still fixes a stacked PR/MR's own failing CI while its parent is unsettled", async () => {
    const reviewRequest = makeReviewRequest({ targetBranch: "parent-branch", ciState: "failed" });
    const decision = await decide(reviewed(), reviewRequest, noDiffFetch, stackContext({ parentSettled: false }));
    assert.deepEqual(decision, { kind: "spawn", step: "fix_ci", headShaBefore: "abc123", diffHashBefore: null });
  });

  it("spawns a rebase agent on conflicts with the parent's branch", async () => {
    const reviewRequest = makeReviewRequest({ targetBranch: "parent-branch", hasConflicts: true });
    const decision = await decide(reviewed(), reviewRequest, noDiffFetch, stackContext());
    assert.deepEqual(decision, { kind: "spawn", step: "rebase", headShaBefore: "abc123", diffHashBefore: null });
  });

  it("spawns a rebase agent for a pending restack even when the forge reports the branch as current", async () => {
    const task = reviewed({ restack: { excludeBranches: ["removed-branch"], requestedAt: "2026-08-20T09:00:00.000Z", agentRequired: true } });
    const reviewRequest = makeReviewRequest({ targetBranch: "parent-branch" });
    const decision = await decide(task, reviewRequest, noDiffFetch, stackContext());
    assert.deepEqual(decision, { kind: "spawn", step: "rebase", headShaBefore: "abc123", diffHashBefore: null });
  });

  it("lets the forge rebase a member whose pending restack only chooses the agent's prompt", async () => {
    const task = reviewed({ restack: { excludeBranches: ["merged-branch"], requestedAt: "2026-08-20T09:00:00.000Z", agentRequired: false } });
    const stack = stackContext({ position: "bottom", desiredBase: "main" });
    assert.deepEqual(await decide(task, makeReviewRequest({ needsRebase: true }), noDiffFetch, stack), {
      kind: "forge_rebase",
      headSha: "abc123",
    });
    assert.deepEqual(await decide(task, makeReviewRequest({ hasConflicts: true, needsRebase: true }), noDiffFetch, stack), {
      kind: "spawn",
      step: "rebase",
      headShaBefore: "abc123",
      diffHashBefore: null,
    });
  });

  it("retargets a task removed from the stack back onto the main branch", async () => {
    const task = reviewed({ releaseCandidate: null, restack: { excludeBranches: ["parent-branch"], requestedAt: "2026-08-20T09:00:00.000Z", agentRequired: true } });
    const reviewRequest = makeReviewRequest({ targetBranch: "parent-branch" });
    const decision = await decide(
      task,
      reviewRequest,
      noDiffFetch,
      stackContext({ position: "standalone", desiredBase: "main" }),
    );
    assert.deepEqual(decision, { kind: "retarget", branch: "main" });
  });

  describe("while a release is draining", () => {
    const draining = (overrides: Partial<StackContext> = {}) =>
      stackContext({ position: "standalone", desiredBase: null, releaseInProgress: true, ...overrides });
    const outsider = (overrides: Partial<Task> = {}) => reviewed({ releaseCandidate: null, ...overrides });
    const HELD = { kind: "noop", phase: "waiting_release" };

    it("does not send a rebase agent to a GitHub task outside the stack", async () => {
      const reviewRequest = makeReviewRequest({ needsRebase: true });
      assert.deepEqual(await decide(outsider(), reviewRequest, noDiffFetch, draining()), HELD);
      assert.deepEqual(await decide(outsider(), reviewRequest, noDiffFetch, draining({ releaseInProgress: false })), {
        kind: "spawn",
        step: "rebase",
        headShaBefore: "abc123",
        diffHashBefore: null,
      });
    });

    it("does not forge-rebase a GitLab task outside the stack", async () => {
      const reviewRequest = makeReviewRequest({ needsRebase: true });
      assert.deepEqual(await decide(outsider({ repoSource: "gitlab" }), reviewRequest, noDiffFetch, draining()), HELD);
    });

    it("does not send an agent to resolve conflicts or to restack either", async () => {
      assert.deepEqual(await decide(outsider(), makeReviewRequest({ hasConflicts: true }), noDiffFetch, draining()), HELD);
      const restack = { excludeBranches: ["feature-9"], requestedAt: APPROVED_AT, agentRequired: true };
      assert.deepEqual(
        await decide(outsider({ restack }), makeReviewRequest(), noDiffFetch, draining({ desiredBase: "main" })),
        HELD,
      );
    });

    it("does not rebase a stale task whose CI is still running", async () => {
      const reviewRequest = makeReviewRequest({ needsRebase: true, ciState: "running" });
      assert.deepEqual(await decide(outsider(), reviewRequest, noDiffFetch, draining()), HELD);
    });

    it("keeps a held task that is waiting on approval labelled that way", async () => {
      const reviewRequest = makeReviewRequest({ needsRebase: true });
      const waiting = outsider({ phase: "waiting_approval" });
      assert.deepEqual(await decide(waiting, reviewRequest, noDiffFetch, draining()), { kind: "noop", phase: "waiting_approval" });
    });

    it("replaces a held task's stale waiting-on-CI label", async () => {
      const reviewRequest = makeReviewRequest({ needsRebase: true });
      assert.deepEqual(await decide(outsider({ phase: "waiting_ci" }), reviewRequest, noDiffFetch, draining()), HELD);
    });

    it("holds a task that joined the stack after the release started", async () => {
      const reviewRequest = makeReviewRequest({ targetBranch: "parent-branch", needsRebase: true });
      const stack = stackContext({ releaseInProgress: true });
      assert.deepEqual(await decide(reviewed(), reviewRequest, noDiffFetch, stack), HELD);
    });

    it("still rebases a member of the release itself", async () => {
      const releasing = reviewed({ releaseCandidate: { ...candidate, releasing: { startedAt: APPROVED_AT } } });
      const reviewRequest = makeReviewRequest({ needsRebase: true });
      const stack = stackContext({ position: "bottom", desiredBase: "main", releaseInProgress: true });
      assert.deepEqual(await decide(releasing, reviewRequest, noDiffFetch, stack), { kind: "forge_rebase", headSha: "abc123" });
    });

    it("leaves CI fixing, review and comment handling of an up-to-date task alone", async () => {
      assert.equal((await decide(outsider(), makeReviewRequest({ ciState: "failed" }), noDiffFetch, draining())).kind, "spawn");
      const unreviewed = outsider({ lastReviewedSha: null });
      assert.deepEqual(await decide(unreviewed, makeReviewRequest(), async () => "new-diff", draining()), {
        kind: "spawn",
        step: "review",
        headShaBefore: "abc123",
        diffHashBefore: "new-diff",
      });
      const commented = makeReviewRequest({ hasUnresolvedComments: true });
      assert.deepEqual(await decide(outsider(), commented, noDiffFetch, draining()), {
        kind: "spawn",
        step: "address_comments",
        headShaBefore: "abc123",
        diffHashBefore: null,
      });
    });
  });

  describe("landing straight after the parent merged", () => {
    const landed = (overrides: Partial<Task> = {}) =>
      reviewed({
        releaseCandidate: { ...candidate, landing: { mainSha: "main-tip", headSha: "abc123", refusedHeadSha: null }, releasing: { startedAt: APPROVED_AT } },
        approval: { approvedAt: APPROVED_AT, headSha: "abc123", diffHash: REVIEWED_DIFF, carriesTo: null, rebasingFrom: null },
        ...overrides,
      });
    const bottom = (overrides: Partial<StackContext> = {}) =>
      stackContext({ position: "bottom", desiredBase: "main", ...overrides });
    const stale = (overrides: Partial<RepoReviewRequest> = {}) =>
      makeReviewRequest({ needsRebase: true, ciState: "running", humanApprovedAt: APPROVED_AT, ...overrides });

    it("merges without rebasing or waiting for CI while main is still the parent's merge", async () => {
      assert.deepEqual(await decide(landed(), stale(), noDiffFetch, bottom()), { kind: "merge" });
    });

    it("ignores the landing of a task that is not part of a release in progress", async () => {
      const idle = landed({
        releaseCandidate: { ...candidate, landing: { mainSha: "main-tip", headSha: "abc123", refusedHeadSha: null }, releasing: null },
      });
      assert.deepEqual(await decide(idle, stale(), noDiffFetch, bottom()), { kind: "forge_rebase", headSha: "abc123" });
    });

    it("falls back to rebasing when something else landed on main", async () => {
      const decision = await decide(landed(), stale(), noDiffFetch, bottom({ mainTipSha: async () => "someone-elses" }));
      assert.deepEqual(decision, { kind: "forge_rebase", headSha: "abc123" });
    });

    it("falls back when the branch moved after it was verified", async () => {
      const decision = await decide(landed(), stale({ headSha: "def456" }), noDiffFetch, bottom());
      assert.deepEqual(decision, { kind: "forge_rebase", headSha: "def456" });
    });

    it("does not land onto main while it conflicts", async () => {
      const decision = await decide(landed(), stale({ hasConflicts: true }), noDiffFetch, bottom());
      assert.deepEqual(decision, { kind: "spawn", step: "rebase", headShaBefore: "abc123", diffHashBefore: null });
    });

    const sameTreeAs = (...pair: string[]) => async (shaA: string, shaB: string) => {
      assert.deepEqual([shaA, shaB], pair);
      return true;
    };
    const squashing = (overrides: Partial<StackContext> = {}) => bottom({ mergesBySquash: async () => true, ...overrides });
    const refusedAt = (refusedHeadSha: string, overrides: Partial<Task> = {}) =>
      landed({
        releaseCandidate: {
          ...candidate,
          landing: { mainSha: "main-tip", headSha: "abc123", refusedHeadSha },
          releasing: { startedAt: APPROVED_AT },
        },
        ...overrides,
      });
    const RESTACK: TaskDecision = { kind: "forge_restack", headSha: "abc123", ontoSha: "main-tip" };
    const REBASE_AGENT: TaskDecision = { kind: "spawn", step: "rebase", headShaBefore: "abc123", diffHashBefore: null };

    it("lands a head whose commit changed but whose tree is the verified one, without waiting for CI", async () => {
      const stack = bottom({ sameTree: sameTreeAs("abc123", "def456") });
      const decision = await decide(landed(), stale({ headSha: "def456" }), async () => REVIEWED_DIFF, stack);
      assert.deepEqual(decision, { kind: "mark_reviewed", headSha: "def456", diffHash: REVIEWED_DIFF });

      const reapproved = landed({
        lastReviewedSha: "def456",
        approval: { approvedAt: APPROVED_AT, headSha: "def456", diffHash: REVIEWED_DIFF, carriesTo: null, rebasingFrom: null },
      });
      assert.deepEqual(await decide(reapproved, stale({ headSha: "def456" }), noDiffFetch, stack), { kind: "merge" });
    });

    it("does not compare trees once something else landed on main", async () => {
      const stack = bottom({
        mainTipSha: async () => "someone-elses",
        sameTree: async () => {
          throw new Error("sameTree should not have been called");
        },
      });
      const decision = await decide(landed(), stale({ headSha: "def456" }), noDiffFetch, stack);
      assert.deepEqual(decision, { kind: "forge_rebase", headSha: "def456" });
    });

    it("restacks a conflicting member on the forge when it squashes on GitHub", async () => {
      assert.deepEqual(await decide(landed(), stale({ hasConflicts: true }), noDiffFetch, squashing()), RESTACK);
    });

    it("restacks a member the forge refused to merge at this head when it squashes on GitHub", async () => {
      assert.deepEqual(await decide(refusedAt("abc123"), stale(), noDiffFetch, squashing()), RESTACK);
    });

    it("retries the merge of a refused member that is neither conflicting nor behind, instead of restacking it", async () => {
      const upToDate = stale({ needsRebase: false });
      assert.deepEqual(await decide(refusedAt("abc123"), upToDate, noDiffFetch, squashing()), { kind: "merge" });
    });

    it("restacks a conflicting head that differs from the verified one only by commit", async () => {
      const stack = squashing({ sameTree: sameTreeAs("abc123", "def456") });
      const decision = await decide(landed(), stale({ headSha: "def456", hasConflicts: true }), noDiffFetch, stack);
      assert.deepEqual(decision, { kind: "forge_restack", headSha: "def456", ontoSha: "main-tip" });
    });

    it("falls back to a rebase for a refused member where it cannot restack", async () => {
      const decision = await decide(refusedAt("abc123"), stale(), noDiffFetch, bottom());
      assert.deepEqual(decision, { kind: "forge_rebase", headSha: "abc123" });
    });

    it("still lands a head other than the one the forge refused", async () => {
      assert.deepEqual(await decide(refusedAt("before-restack"), stale(), noDiffFetch, squashing()), { kind: "merge" });
    });

    it("restacks only once: a restacked head that still conflicts goes to a rebase agent", async () => {
      const decision = await decide(refusedAt("before-restack"), stale({ hasConflicts: true }), noDiffFetch, squashing());
      assert.deepEqual(decision, REBASE_AGENT);
    });

    for (const [name, mergesBySquash] of [["merge commits or rebases", false], ["squashes", true]] as const) {
      it(`does not restack a conflicting GitLab member when the forge ${name}`, async () => {
        const stack = bottom({ mergesBySquash: async () => mergesBySquash });
        const decision = await decide(landed({ repoSource: "gitlab" }), stale({ hasConflicts: true }), noDiffFetch, stack);
        assert.deepEqual(decision, REBASE_AGENT);
      });
    }

    it("does not restack when the forge does not squash", async () => {
      assert.deepEqual(await decide(landed(), stale({ hasConflicts: true }), noDiffFetch, bottom()), REBASE_AGENT);
    });

    it("does not restack once something else landed on main", async () => {
      const stack = squashing({ mainTipSha: async () => "someone-elses" });
      assert.deepEqual(await decide(landed(), stale({ hasConflicts: true }), noDiffFetch, stack), REBASE_AGENT);
    });

    it("does not restack a head whose tree is not the verified one", async () => {
      const decision = await decide(landed(), stale({ headSha: "def456", hasConflicts: true }), noDiffFetch, squashing());
      assert.deepEqual(decision, { ...REBASE_AGENT, headShaBefore: "def456" });
    });

    it("does not restack a member that is not part of a release in progress", async () => {
      const idle = landed({
        releaseCandidate: { ...candidate, landing: { mainSha: "main-tip", headSha: "abc123", refusedHeadSha: null }, releasing: null },
      });
      assert.deepEqual(await decide(idle, stale({ hasConflicts: true }), noDiffFetch, squashing()), REBASE_AGENT);
    });

    it("does not restack a member that is not the bottom of the chain", async () => {
      const stack = squashing({ position: "stacked", desiredBase: "main" });
      assert.deepEqual(await decide(landed(), stale({ hasConflicts: true }), noDiffFetch, stack), REBASE_AGENT);
    });

    it("does not restack while the forge has not settled the merge state", async () => {
      const decision = await decide(landed(), stale({ hasConflicts: true, mergeStateKnown: false }), noDiffFetch, squashing());
      assert.deepEqual(decision, { kind: "noop", phase: "waiting_ci" });
    });

    it("holds the restack owed by a releasing member above the bottom until its turn to land", async () => {
      const restack = { excludeBranches: ["merged-branch"], requestedAt: APPROVED_AT, agentRequired: true };
      const stack = stackContext({ releaseInProgress: true });
      const reviewRequest = makeReviewRequest({ targetBranch: "parent-branch" });
      assert.deepEqual(await decide(landed({ restack }), reviewRequest, noDiffFetch, stack), {
        kind: "noop",
        phase: "waiting_release",
      });
      const idle = reviewed({ restack });
      assert.deepEqual(await decide(idle, reviewRequest, noDiffFetch, stackContext()), REBASE_AGENT);
    });

    it("holds a releasing member above the bottom whose pending restack needs no agent from the forge rebase too", async () => {
      const restack = { excludeBranches: ["merged-branch"], requestedAt: APPROVED_AT, agentRequired: false };
      const stack = stackContext({ releaseInProgress: true });
      const reviewRequest = makeReviewRequest({ targetBranch: "parent-branch", needsRebase: true });
      assert.deepEqual(await decide(landed({ restack }), reviewRequest, noDiffFetch, stack), {
        kind: "noop",
        phase: "waiting_release",
      });
    });

    it("still waits for approval when it has none", async () => {
      const decision = await decide(landed({ approval: null }), stale({ humanApprovedAt: null }), noDiffFetch, bottom());
      assert.deepEqual(decision, { kind: "noop", phase: "waiting_approval" });
    });

    it("still addresses comments left since it was verified", async () => {
      const decision = await decide(landed(), stale({ hasUnresolvedComments: true }), noDiffFetch, bottom());
      assert.deepEqual(decision, {
        kind: "spawn",
        step: "address_comments",
        headShaBefore: "abc123",
        diffHashBefore: null,
      });
    });
  });

  it("fails an approved fork PR/MR instead of adding it to the stack", async () => {
    const task = reviewed({ releaseCandidate: null });
    const decision = await decide(task, makeReviewRequest({ fromFork: true, humanApprovedAt: APPROVED_AT }), noDiffFetch);
    assert.equal(decision.kind, "fail");
    assert.match((decision as { reason: string }).reason, /comes from a fork/);
  });

  it("reports which decisions mean the PR/MR is green, current and reviewed", () => {
    assert.equal(reachedApprovalStage({ kind: "merge" }), true);
    assert.equal(reachedApprovalStage({ kind: "revoke_approval" }), true);
    assert.equal(reachedApprovalStage({ kind: "noop", phase: "waiting_approval" }), true);
    assert.equal(reachedApprovalStage({ kind: "noop", phase: "waiting_ci" }), false);
    assert.equal(reachedApprovalStage({ kind: "noop", phase: "waiting_release" }), false);
    assert.equal(reachedApprovalStage({ kind: "forge_rebase", headSha: "abc123" }), false);
  });
});

describe("decide: watched tasks (a PR/MR and no work item)", () => {
  const reviewed = makeWatchedTask({ lastReviewedSha: "abc123", lastReviewedDiffHash: REVIEWED_DIFF });

  for (const { label, task, reviewRequest, expected } of [
    { label: "waits for CI", task: makeWatchedTask(), reviewRequest: { ciState: "running" }, expected: { kind: "noop", phase: "waiting_ci" } },
    {
      label: "fixes failed CI",
      task: makeWatchedTask(),
      reviewRequest: { ciState: "failed" },
      expected: { kind: "spawn", step: "fix_ci", headShaBefore: "abc123", diffHashBefore: null },
    },
    {
      label: "rebases a conflicted branch",
      task: makeWatchedTask(),
      reviewRequest: { hasConflicts: true },
      expected: { kind: "spawn", step: "rebase", headShaBefore: "abc123", diffHashBefore: null },
    },
    {
      label: "reviews an unreviewed head",
      task: makeWatchedTask(),
      reviewRequest: {},
      expected: { kind: "spawn", step: "review", headShaBefore: "abc123", diffHashBefore: CHANGED_DIFF },
    },
    {
      label: "addresses unresolved comments",
      task: reviewed,
      reviewRequest: { hasUnresolvedComments: true },
      expected: { kind: "spawn", step: "address_comments", headShaBefore: "abc123", diffHashBefore: null },
    },
    { label: "waits for approval", task: reviewed, reviewRequest: {}, expected: { kind: "noop", phase: "waiting_approval" } },
    { label: "notices the merge", task: reviewed, reviewRequest: { state: "merged" }, expected: { kind: "mark_merged" } },
  ] satisfies Array<{ label: string; task: Task; reviewRequest: Partial<RepoReviewRequest>; expected: TaskDecision }>) {
    it(label, async () => {
      assert.deepEqual(await decide(task, makeReviewRequest(reviewRequest), changedDiff()), expected);
    });
  }

  for (const body of [null, "", "  "]) {
    it(`accepts a description of ${JSON.stringify(body)}, which only an agent-opened PR/MR may not have`, async () => {
      const reviewRequest = makeReviewRequest({ body });
      assert.equal((await decide(makeWatchedTask(), reviewRequest, changedDiff())).kind, "spawn");
      assert.equal((await decide(makeLinkedTask(), reviewRequest, changedDiff())).kind, "fail");
    });
  }

  it("still fails on a stdin placeholder in the description or a comment", async () => {
    assert.equal((await decide(makeWatchedTask(), makeReviewRequest({ body: "@-" }), changedDiff())).kind, "fail");
    assert.equal(
      (await decide(makeWatchedTask(), makeReviewRequest({ body: null, hasPlaceholderComment: true }), changedDiff())).kind,
      "fail",
    );
  });
});
