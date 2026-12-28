import { describe, it } from "node:test";
import assert from "node:assert/strict";
import { mkdtempSync, readdirSync, existsSync, writeFileSync, mkdirSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { TaskStore } from "./store.js";
import { makeAttempt, makeTask } from "../testing/fixtures.js";

function makeStateDir(): string {
  return mkdtempSync(join(tmpdir(), "crc-task-store-"));
}

describe("TaskStore", () => {
  it("starts empty on a fresh state directory and creates it", () => {
    const stateDir = join(makeStateDir(), "nested", "state");
    const store = new TaskStore(stateDir);
    assert.deepEqual(store.list(), []);
    assert.ok(existsSync(join(stateDir, "task-logs")));
  });

  it("persists tasks across instances", () => {
    const stateDir = makeStateDir();
    const store = new TaskStore(stateDir);
    const task = makeTask();
    store.save(task);

    const reloaded = new TaskStore(stateDir);
    assert.deepEqual(reloaded.get(task.id), task);
    assert.equal(reloaded.list().length, 1);
  });

  it("stamps updatedAt on save", () => {
    const store = new TaskStore(makeStateDir());
    const task = makeTask({ updatedAt: "2000-01-01T00:00:00.000Z" });
    store.save(task);
    assert.notEqual(task.updatedAt, "2000-01-01T00:00:00.000Z");
    assert.ok(Number.isFinite(Date.parse(task.updatedAt)));
  });

  it("leaves no staging files behind", () => {
    const stateDir = makeStateDir();
    const store = new TaskStore(stateDir);
    store.save(makeTask());
    const leftovers = readdirSync(stateDir).filter((name) => name.endsWith(".tmp"));
    assert.deepEqual(leftovers, []);
  });

  it("removes a task together with its captured logs", () => {
    const stateDir = makeStateDir();
    const store = new TaskStore(stateDir);
    const task = makeTask();
    store.save(task);
    store.writeAttemptLog(task.id, 0, "some output");

    store.remove(task.id);

    assert.equal(store.get(task.id), null);
    assert.equal(store.readAttemptLog(task.id, 0), null);
    assert.deepEqual(new TaskStore(stateDir).list(), []);
  });

  it("round-trips attempt logs and returns null for missing ones", () => {
    const store = new TaskStore(makeStateDir());
    store.writeAttemptLog("task-1", 2, "line one\nline two\n");
    assert.equal(store.readAttemptLog("task-1", 2), "line one\nline two\n");
    assert.equal(store.readAttemptLog("task-1", 3), null);
    assert.equal(store.readAttemptLog("other-task", 0), null);
  });

  it("migrates tasks saved before multi-stage tasks existed", () => {
    const stateDir = makeStateDir();
    const { completedStages: _stages, stageStartedAt: _startedAt, mergedAt: _mergedAt, ...legacy } = makeTask({
      createdAt: "2026-01-02T03:04:05.000Z",
    });
    writeFileSync(join(stateDir, "tasks.json"), JSON.stringify([legacy]), "utf-8");

    const task = new TaskStore(stateDir).get(legacy.id);

    assert.deepEqual(task?.completedStages, []);
    assert.equal(task?.stageStartedAt, "2026-01-02T03:04:05.000Z");
    assert.equal(task?.mergedAt, null);
    assert.equal(task?.repoFullName, legacy.repoFullName);
  });

  it("migrates tasks saved before quick-prompt links existed", () => {
    const stateDir = makeStateDir();
    const { quickPromptId: _quickPromptId, ...legacy } = makeTask();
    writeFileSync(join(stateDir, "tasks.json"), JSON.stringify([legacy]), "utf-8");

    assert.equal(new TaskStore(stateDir).get(legacy.id)?.quickPromptId, null);
  });

  it("migrates attempts saved before stall pokes existed", () => {
    const stateDir = makeStateDir();
    const { pokeCount: _pokeCount, lastPokedAt: _lastPokedAt, resumedAt: _resumedAt, ...legacyAttempt } = makeAttempt();
    writeFileSync(join(stateDir, "tasks.json"), JSON.stringify([{ ...makeTask(), attempts: [legacyAttempt] }]), "utf-8");

    const attempt = new TaskStore(stateDir).get("task-1")?.attempts[0];

    assert.equal(attempt?.pokeCount, 0);
    assert.equal(attempt?.lastPokedAt, null);
    assert.equal(attempt?.resumedAt, null);
    assert.equal(attempt?.startedAt, legacyAttempt.startedAt);
  });

  it("persists an attempt's poke bookkeeping across instances", () => {
    const stateDir = makeStateDir();
    const attempt = makeAttempt({ pokeCount: 3, lastPokedAt: "2026-08-20T11:00:00.000Z", resumedAt: "2026-08-20T10:30:00.000Z" });
    new TaskStore(stateDir).save(makeTask({ attempts: [attempt] }));

    assert.deepEqual(new TaskStore(stateDir).get("task-1")?.attempts[0], attempt);
  });

  it("fails loudly on an attempt with a malformed poke count", () => {
    const stateDir = makeStateDir();
    writeFileSync(join(stateDir, "tasks.json"), JSON.stringify([{ ...makeTask(), attempts: [{ ...makeAttempt(), pokeCount: "3" }] }]), "utf-8");
    assert.throws(() => new TaskStore(stateDir), /task task-1 has an attempt with invalid poke fields/);
  });

  it("persists a task's quick-prompt link across instances", () => {
    const stateDir = makeStateDir();
    new TaskStore(stateDir).save(makeTask({ quickPromptId: "prompt-1" }));
    assert.equal(new TaskStore(stateDir).get("task-1")?.quickPromptId, "prompt-1");
  });

  it("fails loudly on a task with a malformed quick-prompt link", () => {
    const stateDir = makeStateDir();
    writeFileSync(join(stateDir, "tasks.json"), JSON.stringify([{ ...makeTask(), quickPromptId: 7 }]), "utf-8");
    assert.throws(() => new TaskStore(stateDir), /task task-1 has an invalid quickPromptId/);
  });

  it("migrates tasks saved before watched repos existed", () => {
    const stateDir = makeStateDir();
    const { watchedRepoId: _watchedRepoId, ...legacy } = makeTask();
    writeFileSync(join(stateDir, "tasks.json"), JSON.stringify([legacy]), "utf-8");

    assert.equal(new TaskStore(stateDir).get(legacy.id)?.watchedRepoId, null);
  });

  it("persists a task's watched-repo link across instances", () => {
    const stateDir = makeStateDir();
    new TaskStore(stateDir).save(makeTask({ watchedRepoId: "watch-1" }));
    assert.equal(new TaskStore(stateDir).get("task-1")?.watchedRepoId, "watch-1");
  });

  it("fails loudly on a task with a malformed watched-repo link", () => {
    const stateDir = makeStateDir();
    writeFileSync(join(stateDir, "tasks.json"), JSON.stringify([{ ...makeTask(), watchedRepoId: 7 }]), "utf-8");
    assert.throws(() => new TaskStore(stateDir), /task task-1 has an invalid watchedRepoId/);
  });

  it("migrates attempts saved before closure notices existed", () => {
    const stateDir = makeStateDir();
    const { closureNotice: _closureNotice, ...legacyAttempt } = makeAttempt();
    writeFileSync(join(stateDir, "tasks.json"), JSON.stringify([{ ...makeTask(), attempts: [legacyAttempt] }]), "utf-8");

    assert.equal(new TaskStore(stateDir).get("task-1")?.attempts[0].closureNotice, null);
  });

  it("persists an attempt's closure notice across instances", () => {
    const stateDir = makeStateDir();
    const closureNotice = { closesWorkItem: false, sentAt: "2026-08-20T11:00:00.000Z" };
    new TaskStore(stateDir).save(makeTask({ attempts: [makeAttempt({ closureNotice }), makeAttempt()] }));

    const reloaded = new TaskStore(stateDir).get("task-1");

    assert.deepEqual(reloaded?.attempts.map((attempt) => attempt.closureNotice), [closureNotice, null]);
  });

  for (const closureNotice of ["yes", { closesWorkItem: "true", sentAt: "2026-08-20T11:00:00.000Z" }, { closesWorkItem: true }]) {
    it(`fails loudly on an attempt with a malformed closure notice ${JSON.stringify(closureNotice)}`, () => {
      const stateDir = makeStateDir();
      writeFileSync(
        join(stateDir, "tasks.json"),
        JSON.stringify([{ ...makeTask(), attempts: [{ ...makeAttempt(), closureNotice }] }]),
        "utf-8",
      );
      assert.throws(() => new TaskStore(stateDir), /task task-1 has an attempt with an invalid closureNotice/);
    });
  }

  it("fails loudly on a task with malformed stage fields", () => {
    const stateDir = makeStateDir();
    writeFileSync(join(stateDir, "tasks.json"), JSON.stringify([{ ...makeTask(), completedStages: "nope" }]), "utf-8");
    assert.throws(() => new TaskStore(stateDir), /task task-1 has invalid stage fields/);
  });

  it("migrates tasks and attempts saved before CRC stored approvals", () => {
    const stateDir = makeStateDir();
    const { isMaterial: _isMaterial, ...legacyAttempt } = makeAttempt();
    const { approval: _approval, approvalCancelledAt: _approvalCancelledAt, ...legacy } = makeTask({ attempts: [] });
    writeFileSync(join(stateDir, "tasks.json"), JSON.stringify([{ ...legacy, attempts: [legacyAttempt] }]), "utf-8");

    const task = new TaskStore(stateDir).get("task-1");

    assert.equal(task?.approval, null);
    assert.equal(task?.approvalCancelledAt, null);
    assert.equal(task?.attempts[0].isMaterial, null);
  });

  it("persists a stored approval and each attempt's is_material report across instances", () => {
    const stateDir = makeStateDir();
    const task = makeTask({
      approval: { approvedAt: "2026-08-20T11:00:00.000Z", headSha: "abc123", diffHash: "diff-hash-1", carriesTo: "def456", rebasingFrom: null },
      approvalCancelledAt: "2026-08-20T10:00:00.000Z",
      attempts: [makeAttempt({ isMaterial: false }), makeAttempt({ isMaterial: true })],
    });
    new TaskStore(stateDir).save(task);

    const reloaded = new TaskStore(stateDir).get("task-1");
    assert.deepEqual(reloaded?.approval, task.approval);
    assert.equal(reloaded?.approvalCancelledAt, "2026-08-20T10:00:00.000Z");
    assert.deepEqual(reloaded?.attempts.map((attempt) => attempt.isMaterial), [false, true]);
  });

  it("fails loudly on an attempt with a malformed is_material report", () => {
    const stateDir = makeStateDir();
    writeFileSync(join(stateDir, "tasks.json"), JSON.stringify([{ ...makeTask(), attempts: [{ ...makeAttempt(), isMaterial: "true" }] }]), "utf-8");
    assert.throws(() => new TaskStore(stateDir), /task task-1 has an attempt with an invalid isMaterial/);
  });

  for (const approval of ["yes", { headSha: "abc123", diffHash: null }, { approvedAt: "2026-08-20T11:00:00.000Z", headSha: 5, diffHash: null, carriesTo: null, rebasingFrom: null }, { approvedAt: "2026-08-20T11:00:00.000Z", headSha: null, diffHash: null, carriesTo: "abc123", rebasingFrom: null }, { approvedAt: "2026-08-20T11:00:00.000Z", headSha: "abc123", diffHash: null }]) {
    it(`fails loudly on a task with a malformed approval ${JSON.stringify(approval)}`, () => {
      const stateDir = makeStateDir();
      writeFileSync(join(stateDir, "tasks.json"), JSON.stringify([{ ...makeTask(), approval }]), "utf-8");
      assert.throws(() => new TaskStore(stateDir), /task task-1 has an invalid approval/);
    });
  }

  it("fails loudly on a task with a malformed approvalCancelledAt", () => {
    const stateDir = makeStateDir();
    writeFileSync(join(stateDir, "tasks.json"), JSON.stringify([{ ...makeTask(), approvalCancelledAt: 5 }]), "utf-8");
    assert.throws(() => new TaskStore(stateDir), /task task-1 has an invalid approvalCancelledAt/);
  });

  it("loads a task stored before release candidates existed as outside the stack", () => {
    const stateDir = makeStateDir();
    const { releaseCandidate: _candidate, restack: _restack, ...stored } = makeTask();
    writeFileSync(join(stateDir, "tasks.json"), JSON.stringify([stored]), "utf-8");
    const [task] = new TaskStore(stateDir).list();
    assert.equal(task.releaseCandidate, null);
    assert.equal(task.restack, null);
  });

  it("fails loudly on a task with a malformed releaseCandidate", () => {
    const stateDir = makeStateDir();
    const releaseCandidate = { enteredAt: 5, state: "pending" as const, verified: null, landing: null, releasing: null };
    writeFileSync(join(stateDir, "tasks.json"), JSON.stringify([{ ...makeTask(), releaseCandidate }]), "utf-8");
    assert.throws(() => new TaskStore(stateDir), /task task-1 has an invalid releaseCandidate/);
  });

  it("loads a release candidate stored before releases were batched as not releasing", () => {
    const stateDir = makeStateDir();
    const releaseCandidate = { enteredAt: "2026-08-20T11:00:00.000Z", state: "pending" as const, verified: null, landing: null };
    writeFileSync(join(stateDir, "tasks.json"), JSON.stringify([{ ...makeTask(), releaseCandidate }]), "utf-8");
    const [task] = new TaskStore(stateDir).list();
    assert.deepEqual(task.releaseCandidate, { ...releaseCandidate, releasing: null });
  });

  it("loads a release candidate stored before release states existed as pending", () => {
    const stateDir = makeStateDir();
    const releaseCandidate = { enteredAt: "2026-08-20T11:00:00.000Z", verified: null, landing: null, releasing: null };
    writeFileSync(join(stateDir, "tasks.json"), JSON.stringify([{ ...makeTask(), releaseCandidate }]), "utf-8");
    const [task] = new TaskStore(stateDir).list();
    assert.deepEqual(task.releaseCandidate, { ...releaseCandidate, state: "pending" });
  });

  for (const state of ["failed", "paused", "", 5, null]) {
    it(`fails loudly on a release candidate whose state is ${JSON.stringify(state)}`, () => {
      const stateDir = makeStateDir();
      const releaseCandidate = { enteredAt: "2026-08-20T11:00:00.000Z", state, verified: null, landing: null, releasing: null };
      writeFileSync(join(stateDir, "tasks.json"), JSON.stringify([{ ...makeTask(), releaseCandidate }]), "utf-8");
      assert.throws(() => new TaskStore(stateDir), /task task-1 has an invalid releaseCandidate/);
    });
  }

  it("loads a landing stored before refused heads were recorded with none refused", () => {
    const stateDir = makeStateDir();
    const releaseCandidate = {
      enteredAt: "2026-08-20T11:00:00.000Z",
      state: "pending" as const,
      verified: null,
      landing: { mainSha: "main-1", headSha: "head-1" },
      releasing: null,
    };
    writeFileSync(join(stateDir, "tasks.json"), JSON.stringify([{ ...makeTask(), releaseCandidate }]), "utf-8");
    const [task] = new TaskStore(stateDir).list();
    assert.deepEqual(task.releaseCandidate?.landing, { mainSha: "main-1", headSha: "head-1", refusedHeadSha: null });
  });

  it("persists a landing's refused head across instances", () => {
    const stateDir = makeStateDir();
    const releaseCandidate = {
      enteredAt: "2026-08-20T11:00:00.000Z",
      state: "pending" as const,
      verified: null,
      landing: { mainSha: "main-1", headSha: "head-2", refusedHeadSha: "head-1" },
      releasing: { startedAt: "2026-08-20T11:30:00.000Z" },
    };
    new TaskStore(stateDir).save(makeTask({ releaseCandidate }));
    assert.deepEqual(new TaskStore(stateDir).list()[0].releaseCandidate, releaseCandidate);
  });

  for (const landing of [
    { mainSha: "main-1", headSha: "head-1", refusedHeadSha: 5 },
    { mainSha: "main-1", headSha: "head-1", refusedHeadSha: true },
    { mainSha: "main-1", refusedHeadSha: null },
    { headSha: "head-1", refusedHeadSha: null },
    "main-1",
  ]) {
    it(`fails loudly on a release candidate whose landing is ${JSON.stringify(landing)}`, () => {
      const stateDir = makeStateDir();
      const releaseCandidate = { enteredAt: "2026-08-20T11:00:00.000Z", state: "pending" as const, verified: null, landing, releasing: null };
      writeFileSync(join(stateDir, "tasks.json"), JSON.stringify([{ ...makeTask(), releaseCandidate }]), "utf-8");
      assert.throws(() => new TaskStore(stateDir), /task task-1 has an invalid releaseCandidate/);
    });
  }

  it("persists a release in progress across instances", () => {
    const stateDir = makeStateDir();
    const releaseCandidate = {
      enteredAt: "2026-08-20T11:00:00.000Z",
      state: "releasable" as const,
      verified: null,
      landing: null,
      releasing: { startedAt: "2026-08-20T11:30:00.000Z" },
    };
    new TaskStore(stateDir).save(makeTask({ releaseCandidate }));
    assert.deepEqual(new TaskStore(stateDir).list()[0].releaseCandidate, releaseCandidate);
  });

  for (const releasing of [{ startedAt: 5 }, {}, "2026-08-20T11:30:00.000Z", true]) {
    it(`fails loudly on a release candidate whose releasing is ${JSON.stringify(releasing)}`, () => {
      const stateDir = makeStateDir();
      const releaseCandidate = { enteredAt: "2026-08-20T11:00:00.000Z", state: "pending" as const, verified: null, landing: null, releasing };
      writeFileSync(join(stateDir, "tasks.json"), JSON.stringify([{ ...makeTask(), releaseCandidate }]), "utf-8");
      assert.throws(() => new TaskStore(stateDir), /task task-1 has an invalid releaseCandidate/);
    });
  }

  it("loads a task stored before forge rebases were recorded with none requested", () => {
    const stateDir = makeStateDir();
    const { forgeRebase: _forgeRebase, ...stored } = makeTask();
    writeFileSync(join(stateDir, "tasks.json"), JSON.stringify([stored]), "utf-8");
    const [task] = new TaskStore(stateDir).list();
    assert.equal(task.forgeRebase, null);
  });

  it("round-trips a recorded forge rebase", () => {
    const stateDir = makeStateDir();
    const forgeRebase = { headSha: "abc123", requestedAt: "2026-08-20T12:00:00.000Z" };
    new TaskStore(stateDir).save(makeTask({ forgeRebase }));
    assert.deepEqual(new TaskStore(stateDir).list()[0].forgeRebase, forgeRebase);
  });

  it("fails loudly on a task with a malformed forgeRebase", () => {
    const stateDir = makeStateDir();
    const forgeRebase = { headSha: "abc123" };
    writeFileSync(join(stateDir, "tasks.json"), JSON.stringify([{ ...makeTask(), forgeRebase }]), "utf-8");
    assert.throws(() => new TaskStore(stateDir), /task task-1 has an invalid forgeRebase/);
  });

  it("loads a restack stored before restacks could be left to the forge as requiring an agent", () => {
    const stateDir = makeStateDir();
    const restack = { excludeBranches: ["feature-12"], requestedAt: "2026-08-20T09:00:00.000Z" };
    writeFileSync(join(stateDir, "tasks.json"), JSON.stringify([{ ...makeTask(), restack }]), "utf-8");
    const [task] = new TaskStore(stateDir).list();
    assert.deepEqual(task.restack, { ...restack, agentRequired: true });
  });

  it("fails loudly on a task whose restack has a malformed agentRequired", () => {
    const stateDir = makeStateDir();
    const restack = { excludeBranches: ["feature-12"], requestedAt: "2026-08-20T09:00:00.000Z", agentRequired: "yes" };
    writeFileSync(join(stateDir, "tasks.json"), JSON.stringify([{ ...makeTask(), restack }]), "utf-8");
    assert.throws(() => new TaskStore(stateDir), /task task-1 has an invalid restack/);
  });

  it("fails loudly on a task with a malformed restack", () => {
    const stateDir = makeStateDir();
    const restack = { excludeBranches: "feature" };
    writeFileSync(join(stateDir, "tasks.json"), JSON.stringify([{ ...makeTask(), restack }]), "utf-8");
    assert.throws(() => new TaskStore(stateDir), /task task-1 has an invalid restack/);
  });

  it("fails loudly on a malformed tasks file", () => {
    const stateDir = makeStateDir();
    mkdirSync(stateDir, { recursive: true });
    writeFileSync(join(stateDir, "tasks.json"), "not json", "utf-8");
    assert.throws(() => new TaskStore(stateDir));
  });

  it("fails loudly when the tasks file is not an array", () => {
    const stateDir = makeStateDir();
    writeFileSync(join(stateDir, "tasks.json"), "{}", "utf-8");
    assert.throws(() => new TaskStore(stateDir), /expected a JSON array/);
  });
});
