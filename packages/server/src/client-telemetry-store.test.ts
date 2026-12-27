import { afterEach, beforeEach, describe, it } from "node:test";
import assert from "node:assert/strict";
import { appendFileSync, mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { CLIENT_TELEMETRY_RETAINED, ClientTelemetryStore, type ClientTelemetryRecord } from "./client-telemetry-store.js";

function record(seq: number, sessionId = "s"): ClientTelemetryRecord {
  return { receivedAt: 2, sessionId, userAgent: "Safari", seq, at: 1, type: "tick", detail: { source: 1, error: null } };
}

function range(start: number, count: number): ClientTelemetryRecord[] {
  return Array.from({ length: count }, (_, i) => record(start + i));
}

describe("client telemetry store", () => {
  let stateDir: string;
  let path: string;

  beforeEach(() => {
    stateDir = mkdtempSync(join(tmpdir(), "crc-client-telemetry-store-"));
    path = join(stateDir, "client-telemetry.jsonl");
  });

  afterEach(() => rmSync(stateDir, { recursive: true, force: true }));

  const storedLines = () => readFileSync(path, "utf-8").split("\n").length - 1;

  it("restores its records after a restart and still recognises duplicates", () => {
    new ClientTelemetryStore(stateDir).add([record(0), record(1)]);
    const restarted = new ClientTelemetryStore(stateDir);
    assert.deepEqual(restarted.list(), [record(0), record(1)]);
    assert.deepEqual(restarted.add([record(1), record(2), record(1, "other")]), [record(2), record(1, "other")]);
    assert.deepEqual(new ClientTelemetryStore(stateDir).list("s"), [record(0), record(1), record(2)]);
  });

  it("bounds the file while running and trims it to the retained tail at start", () => {
    const store = new ClientTelemetryStore(stateDir);
    for (let start = 0; start < 3 * CLIENT_TELEMETRY_RETAINED; start += 1000) {
      store.add(range(start, 1000));
      assert.ok(storedLines() <= 2 * CLIENT_TELEMETRY_RETAINED);
    }
    assert.ok(storedLines() > CLIENT_TELEMETRY_RETAINED);

    const restarted = new ClientTelemetryStore(stateDir);
    assert.equal(storedLines(), CLIENT_TELEMETRY_RETAINED);
    assert.deepEqual(restarted.list(), store.list());
    assert.equal(restarted.list()[0].seq, 2 * CLIENT_TELEMETRY_RETAINED);
  });

  it("discards an append cut short by a crash", () => {
    new ClientTelemetryStore(stateDir).add([record(0)]);
    appendFileSync(path, '{"receivedAt":2,"sess');
    const restarted = new ClientTelemetryStore(stateDir);
    restarted.add([record(1)]);
    assert.deepEqual(new ClientTelemetryStore(stateDir).list(), [record(0), record(1)]);
  });

  it("refuses to start on a malformed or unwritable file", () => {
    writeFileSync(path, '{"seq":1}\n');
    assert.throws(() => new ClientTelemetryStore(stateDir), /line 1 is not a telemetry record/);
    rmSync(path);
    mkdirSync(path);
    assert.throws(() => new ClientTelemetryStore(stateDir), /EISDIR/);
  });

  it("does not retain records it could not write, so a resend is accepted", () => {
    const store = new ClientTelemetryStore(stateDir);
    rmSync(path);
    mkdirSync(path);
    assert.throws(() => store.add([record(0)]));
    assert.deepEqual(store.list(), []);
    rmSync(path, { recursive: true });
    writeFileSync(path, "");
    assert.deepEqual(store.add([record(0)]), [record(0)]);
  });
});
