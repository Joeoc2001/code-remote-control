import { describe, it } from "node:test";
import assert from "node:assert/strict";
import { mkdtempSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { makeTask } from "../testing/fixtures.js";
import { WatchedRepoStore, type NewWatchedRepo } from "./watched-repo-store.js";

const NEW_WATCH: NewWatchedRepo = {
  repoSource: "github",
  repoFullName: "acme/widgets",
  configByStep: makeTask().configByStep,
  seenReviewRequestIds: ["1", "2"],
  createdAt: "2026-08-20T12:00:00.000Z",
};

const makeStateDir = () => mkdtempSync(join(tmpdir(), "crc-watched-repos-"));

describe("WatchedRepoStore", () => {
  it("persists added, updated and removed watches across instances", () => {
    const stateDir = makeStateDir();
    const store = new WatchedRepoStore(stateDir);
    const kept = store.add(NEW_WATCH);
    const dropped = store.add({ ...NEW_WATCH, repoSource: "gitlab" });
    assert.deepEqual(kept, { ...NEW_WATCH, id: kept.id, paused: false, pendingSince: {}, lastCheckedAt: null, error: null });

    const updated = store.update(kept.id, { paused: true, pendingSince: { "3": NEW_WATCH.createdAt }, error: "boom" });
    assert.equal(store.remove(dropped.id), true);

    const reloaded = new WatchedRepoStore(stateDir);
    assert.deepEqual(reloaded.list(), [updated]);
    assert.deepEqual(reloaded.get(kept.id), updated);
    assert.deepEqual(reloaded.findByRepo(NEW_WATCH), updated);
    assert.equal(reloaded.findByRepo({ ...NEW_WATCH, repoSource: "gitlab" }), null);
  });

  it("refuses a second watch of the same repository", () => {
    const store = new WatchedRepoStore(makeStateDir());
    store.add(NEW_WATCH);
    assert.throws(() => store.add(NEW_WATCH), /already watched/);
  });

  it("reports unknown ids", () => {
    const store = new WatchedRepoStore(makeStateDir());
    assert.equal(store.get("nope"), null);
    assert.equal(store.update("nope", { paused: true }), null);
    assert.equal(store.remove("nope"), false);
  });

  const valid = { ...NEW_WATCH, id: "a", paused: false, pendingSince: {}, lastCheckedAt: null, error: null };
  for (const [label, contents] of Object.entries({
    "not an array": {},
    "an invalid repository": [{ ...valid, repoFullName: "widgets" }],
    "an incomplete configuration": [{ ...valid, configByStep: { review: "default" } }],
    "non-string seen ids": [{ ...valid, seenReviewRequestIds: [1] }],
    "an unparseable pending time": [{ ...valid, pendingSince: { "3": "yesterday-ish" } }],
    "a repository watched twice": [valid, { ...valid, id: "b" }],
  })) {
    it(`fails loudly on a file with ${label}`, () => {
      const stateDir = makeStateDir();
      writeFileSync(join(stateDir, "watched-repos.json"), JSON.stringify(contents), "utf-8");
      assert.throws(() => new WatchedRepoStore(stateDir), /is malformed/);
    });
  }
});
