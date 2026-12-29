const { test, describe, beforeEach, afterEach } = require("node:test");
const assert = require("node:assert/strict");
const { existsSync, mkdtempSync, readdirSync, readFileSync, rmSync, statSync, writeFileSync } = require("node:fs");
const os = require("node:os");
const path = require("node:path");
const { ACTIVITY_REFRESH_MS, INSTANCE_STATES, startMetadataServer, tryAgentHook, writeInstanceStatus: writeStatusFile } = require("./helpers/crc-agent.js");

describe("instance-status hook", () => {
  let root;
  let statusPath;

  beforeEach(() => {
    root = mkdtempSync(path.join(os.tmpdir(), "crc-instance-status-"));
    statusPath = path.join(root, "crc-instance-status.json");
  });

  afterEach(() => {
    rmSync(root, { recursive: true, force: true });
  });

  const writeInstanceStatus = (state) => writeStatusFile(statusPath, state);
  const readStatus = () => JSON.parse(readFileSync(statusPath, "utf-8"));
  const statusInode = () => statSync(statusPath).ino;

  for (const state of INSTANCE_STATES) {
    test(`writes { state: "${state}", updatedAt, lastActivityAt }`, () => {
      assert.equal(writeInstanceStatus(state), true);

      const status = readStatus();
      assert.deepEqual(Object.keys(status).sort(), ["lastActivityAt", "state", "updatedAt"]);
      assert.equal(status.state, state);
      assert.equal(new Date(status.updatedAt).toISOString(), status.updatedAt);
      assert.equal(status.lastActivityAt, status.updatedAt);
    });
  }

  test("rejects any other state, including the booleans of the old schema", () => {
    for (const bad of ["finished!", "true", true, false, undefined, "idle_prompt"]) {
      assert.throws(() => writeInstanceStatus(bad), /expects one of working, waiting, awaiting-background, finished/);
    }
    assert.equal(existsSync(statusPath), false);
  });

  test("skips the write when the stored state already matches", () => {
    writeInstanceStatus("waiting");
    const before = readStatus();
    const inodeBefore = statusInode();

    assert.equal(writeInstanceStatus("waiting"), false);
    assert.deepEqual(readStatus(), before);
    assert.equal(statusInode(), inodeBefore);
  });

  test("refreshes lastActivityAt but keeps updatedAt once the stored activity is stale", () => {
    const changedAt = "2026-08-30T10:00:00.000Z";
    const staleActivity = new Date(Date.now() - ACTIVITY_REFRESH_MS - 1_000).toISOString();
    writeFileSync(statusPath, JSON.stringify({ state: "working", updatedAt: changedAt, lastActivityAt: staleActivity }));
    const before = Date.now();

    assert.equal(writeInstanceStatus("working"), true);

    const status = readStatus();
    assert.equal(status.state, "working");
    assert.equal(status.updatedAt, changedAt);
    assert.ok(Date.parse(status.lastActivityAt) >= before);
  });

  test("skips the write while the stored activity is still fresh", () => {
    const changedAt = "2026-08-30T10:00:00.000Z";
    const freshActivity = new Date(Date.now() - ACTIVITY_REFRESH_MS + 10_000).toISOString();
    writeFileSync(statusPath, JSON.stringify({ state: "working", updatedAt: changedAt, lastActivityAt: freshActivity }));

    assert.equal(writeInstanceStatus("working"), false);
    assert.deepEqual(readStatus(), { state: "working", updatedAt: changedAt, lastActivityAt: freshActivity });
  });

  test("moves updatedAt forward when the state changes", () => {
    writeFileSync(statusPath, JSON.stringify({ state: "awaiting-background", updatedAt: "2026-08-30T10:00:00.000Z", lastActivityAt: "2026-08-30T10:00:00.000Z" }));

    assert.equal(writeInstanceStatus("working"), true);

    const status = readStatus();
    assert.notEqual(status.updatedAt, "2026-08-30T10:00:00.000Z");
    assert.equal(status.updatedAt, status.lastActivityAt);
  });

  test("rewrites the file atomically when the state changes", () => {
    writeInstanceStatus("waiting");
    const inodeBefore = statusInode();

    assert.equal(writeInstanceStatus("working"), true);
    assert.equal(readStatus().state, "working");
    assert.notEqual(statusInode(), inodeBefore);
  });

  test("repairs a corrupt status file instead of skipping the write", () => {
    writeFileSync(statusPath, "not json at all");

    assert.equal(writeInstanceStatus("working"), true);
    assert.equal(readStatus().state, "working");
  });

  test("leaves no staging file behind", () => {
    writeInstanceStatus("working");
    writeInstanceStatus("finished");

    assert.deepEqual(readdirSync(root), ["crc-instance-status.json"]);
  });

  test("writes the state named on the command line", () => {
    assert.equal(tryAgentHook(["instance-status", "waiting"], { env: { CRC_INSTANCE_STATUS_PATH: statusPath } }).status, 0);

    assert.equal(readStatus().state, "waiting");
  });

  test("reads the whole hook payload, so a harness still writing it never sees a closed pipe", () => {
    const result = tryAgentHook(["instance-status", "working"], { env: { CRC_INSTANCE_STATUS_PATH: statusPath }, input: "x".repeat(1_000_000) });

    assert.equal(result.error, undefined);
    assert.equal(result.status, 0);
  });

  test("exits non-zero when the command line names an unknown state", () => {
    const result = tryAgentHook(["instance-status", "confused"], { env: { CRC_INSTANCE_STATUS_PATH: statusPath } });

    assert.notEqual(result.status, 0);
    assert.match(result.stderr, /expects one of working, waiting, awaiting-background, finished, got 'confused'/);
    assert.equal(existsSync(statusPath), false);
  });
});

describe("instance status states", () => {
  const readRepoFile = (...segments) => readFileSync(path.join(__dirname, "..", ...segments), "utf-8");

  test("accepts exactly the states the shared type declares", () => {
    const [, variants] = readRepoFile("crates", "protocol", "src", "metadata.rs").match(/pub enum InstanceState \{([^}]+)\}/);
    const declared = [...variants.matchAll(/(\w+),/g)].map(([, name]) => name.replace(/(?<=[a-z])[A-Z]/g, "-$&").toLowerCase());

    assert.deepEqual(INSTANCE_STATES, declared);
  });

  test("the metadata server accepts every state the hook writes", async () => {
    const root = mkdtempSync(path.join(os.tmpdir(), "crc-instance-status-"));
    const statusPath = path.join(root, "crc-instance-status.json");
    const server = await startMetadataServer({ CRC_INSTANCE_STATUS_PATH: statusPath });
    try {
      for (const state of INSTANCE_STATES) {
        writeStatusFile(statusPath, state);
        assert.equal((await (await fetch(`${server.url}/api/instance-status`)).json()).state, state);
      }
    } finally {
      await server.stop();
      rmSync(root, { recursive: true, force: true });
    }
  });

  test("the session script treats only the finished state as a finished task", () => {
    const script = readRepoFile("docker", "start-agent-session.sh");

    assert.match(script, /grep -q '"state"\[\[:space:\]\]\*:\[\[:space:\]\]\*"finished"'/);
  });
});
