import { test, describe, beforeEach, afterEach } from "node:test";
import assert from "node:assert/strict";
import { once } from "node:events";
import { mkdtempSync, rmSync, writeFileSync } from "node:fs";
import { connect } from "node:net";
import { tmpdir } from "node:os";
import path from "node:path";
import { startMetadataServer, writeInstanceStatus as writeStatusFile } from "./helpers/crc-agent.js";

describe("container metadata server: instance status", () => {
  let root: string;
  let statusPath: string;
  let server: Awaited<ReturnType<typeof startMetadataServer>>;

  const writeInstanceStatus = (state: string) => writeStatusFile(statusPath, state);

  async function readInstanceStatus() {
    const response = await fetch(`${server.url}/api/instance-status`);
    assert.equal(response.headers.get("content-type"), "application/json");
    const body = await response.json();
    if (response.status !== 200) {
      assert.equal(response.status, 500);
      throw new Error(body.error);
    }
    return body;
  }

  beforeEach(async () => {
    root = mkdtempSync(path.join(tmpdir(), "crc-metadata-status-"));
    statusPath = path.join(root, "crc-instance-status.json");
    server = await startMetadataServer({ CRC_INSTANCE_STATUS_PATH: statusPath });
  });

  afterEach(async () => {
    await server.stop();
    rmSync(root, { recursive: true, force: true });
  });

  test("reports working when no hook has run yet", async () => {
    assert.deepEqual(await readInstanceStatus(), { state: "working", updatedAt: null, lastActivityAt: null });
  });

  for (const state of ["working", "waiting", "awaiting-background", "finished"] as const) {
    test(`round-trips the '${state}' state written by the hook`, async () => {
      writeInstanceStatus(state);

      const status = await readInstanceStatus();
      assert.equal(status.state, state);
      assert.equal(typeof status.updatedAt, "string");
    });
  }

  test("omits pending tasks when the hook recorded none", async () => {
    writeInstanceStatus("finished");

    assert.ok(!("pendingTasks" in (await readInstanceStatus())));
  });

  for (const [name, pendingTasks] of [
    ["not a list", "bq17zaptz"],
    ["a list of bare ids", ["bq17zaptz"]],
    ["missing a label", [{ id: "bq17zaptz", kind: "shell" }]],
    ["of an unknown kind", [{ id: "bq17zaptz", kind: "daemon", label: "Wait" }]],
    ["missing an id", [{ kind: "shell", label: "Wait" }]],
  ] as const) {
    test(`fails loudly on pending tasks that are ${name}`, async () => {
      writeFileSync(statusPath, JSON.stringify({ state: "awaiting-background", pendingTasks, updatedAt: "2026-08-30T10:00:00.000Z" }));

      await assert.rejects(readInstanceStatus(), /malformed pendingTasks/);
    });
  }

  test("round-trips the activity heartbeat separately from the state-change time", async () => {
    writeFileSync(statusPath, JSON.stringify({ state: "working", updatedAt: "2026-08-30T10:00:00.000Z", lastActivityAt: "2026-08-30T12:30:00.000Z" }));

    assert.deepEqual(await readInstanceStatus(), {
      state: "working",
      updatedAt: "2026-08-30T10:00:00.000Z",
      lastActivityAt: "2026-08-30T12:30:00.000Z",
    });
  });

  test("falls back to updatedAt for a status file written before the heartbeat existed", async () => {
    writeFileSync(statusPath, JSON.stringify({ state: "working", updatedAt: "2026-08-30T10:00:00.000Z" }));

    assert.equal((await readInstanceStatus()).lastActivityAt, "2026-08-30T10:00:00.000Z");
  });

  test("reports the hook's heartbeat", async () => {
    writeInstanceStatus("working");

    const status = await readInstanceStatus();
    assert.equal(typeof status.lastActivityAt, "string");
    assert.equal(status.lastActivityAt, status.updatedAt);
  });

  test("fails loudly on a heartbeat that is not a timestamp string", async () => {
    writeFileSync(statusPath, JSON.stringify({ state: "working", updatedAt: "2026-08-30T10:00:00.000Z", lastActivityAt: 12 }));

    await assert.rejects(readInstanceStatus(), /malformed lastActivityAt/);
  });

  test("fails loudly on a state it does not know", async () => {
    writeFileSync(statusPath, JSON.stringify({ state: "confused", updatedAt: "2026-08-30T10:00:00.000Z" }));

    await assert.rejects(readInstanceStatus(), /malformed/);
  });

  test("fails loudly on the booleans of the old schema", async () => {
    writeFileSync(statusPath, JSON.stringify({ finished: true, updatedAt: "2026-08-30T10:00:00.000Z" }));

    await assert.rejects(readInstanceStatus(), /malformed/);
  });

  test("fails loudly on a missing timestamp", async () => {
    writeFileSync(statusPath, JSON.stringify({ state: "waiting" }));

    await assert.rejects(readInstanceStatus(), /malformed/);
  });

  test("fails loudly on a file that is not JSON", async () => {
    writeFileSync(statusPath, "not json at all");

    await assert.rejects(readInstanceStatus(), /^Error: Failed to read instance status: .* is not JSON/);
  });

  test("answers 404 to anything but its two GET endpoints", async () => {
    for (const [method, path] of [["GET", "/"], ["GET", "/api/instance-status?x=1"], ["POST", "/api/instance-status"], ["DELETE", "/api/code-status"]]) {
      const response = await fetch(`${server.url}${path}`, { method, body: method === "POST" ? "x".repeat(100_000) : undefined });

      assert.equal(response.status, 404, `${method} ${path}`);
      assert.deepEqual(await response.json(), { error: "Not found" });
    }
  });

  test("keeps answering while other clients connect and send nothing", async () => {
    const idle = Array.from({ length: 50 }, () => connect(server.port, "127.0.0.1"));
    try {
      await Promise.all(idle.map((socket) => once(socket, "connect")));
      idle[0].write("GET /api/instance-status HTTP/1.1\r\nHost: x\r\n");

      const statuses = await Promise.all(Array.from({ length: 20 }, () => readInstanceStatus()));

      assert.ok(statuses.every((status) => status.state === "working"));
      const [answer] = await Promise.all([once(idle[0], "data"), idle[0].write("\r\n")]);
      assert.match(String(answer[0]), /^HTTP\/1\.1 200 OK\r\n/);
    } finally {
      for (const socket of idle) socket.destroy();
    }
  });
});
