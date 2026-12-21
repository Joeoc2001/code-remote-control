import { afterEach, beforeEach, describe, mock, test } from "node:test";
import assert from "node:assert/strict";
import {
  TELEMETRY_BATCH_LIMIT,
  TELEMETRY_BUFFER_LIMIT,
  TELEMETRY_FLUSH_MS,
  createTelemetry,
  type TelemetryBatch,
} from "../packages/client/src/telemetry.ts";

function setup(send: (batch: TelemetryBatch) => Promise<void>) {
  return createTelemetry({
    sessionId: "session-1",
    userAgent: "test-agent",
    now: () => Date.now(),
    context: () => ({ visibility: "visible" }),
    send,
  });
}

describe("client telemetry", () => {
  beforeEach(() => mock.timers.enable({ apis: ["setInterval", "Date"], now: 1_000_000 }));
  afterEach(() => mock.timers.reset());

  test("sends recorded entries with the page context and removes them once delivered", async () => {
    const sent: TelemetryBatch[] = [];
    const telemetry = setup(async (batch) => {
      sent.push(batch);
    });
    telemetry.record("event-stream-open", { source: 1 });
    await telemetry.flush();
    await telemetry.flush();
    telemetry.stop();

    assert.deepEqual(sent, [
      {
        sessionId: "session-1",
        userAgent: "test-agent",
        dropped: 0,
        entries: [{ seq: 0, at: 1_000_000, type: "event-stream-open", detail: { visibility: "visible", source: 1 } }],
      },
    ]);
  });

  test("keeps entries through failed sends and collapses the failures into one entry", async () => {
    let fail = true;
    const sent: TelemetryBatch[] = [];
    const telemetry = setup(async (batch) => {
      if (fail) throw new TypeError("Load failed");
      sent.push(batch);
    });
    telemetry.record("event-stream-error", { source: 1 });
    await telemetry.flush();
    mock.timers.setTime(Date.now() + 5000);
    await telemetry.flush();
    fail = false;
    await telemetry.flush();
    telemetry.stop();

    assert.equal(sent.length, 1);
    assert.deepEqual(
      sent[0].entries.map((entry) => [entry.type, entry.detail.failures ?? null, entry.detail.lastError ?? null]),
      [
        ["event-stream-error", null, null],
        ["telemetry-send-failed", 2, "TypeError: Load failed"],
      ],
    );
  });

  test("bounds the buffer, reports what it dropped, and sends in batches", async () => {
    const sent: TelemetryBatch[] = [];
    const telemetry = setup(async (batch) => {
      sent.push(batch);
    });
    for (let i = 0; i < TELEMETRY_BUFFER_LIMIT + 5; i++) telemetry.record("tick", { i });
    await telemetry.flush();
    await telemetry.flush();
    telemetry.stop();

    assert.equal(sent[0].entries.length, TELEMETRY_BATCH_LIMIT);
    assert.equal(sent[0].dropped, 5);
    assert.equal(sent[0].entries[0].detail.i, 5);
    assert.equal(sent[1].dropped, 0);
  });

  test("flushes on a timer", async () => {
    const sent: TelemetryBatch[] = [];
    const telemetry = setup(async (batch) => {
      sent.push(batch);
    });
    telemetry.record("tick");
    mock.timers.tick(TELEMETRY_FLUSH_MS);
    await Promise.resolve();
    telemetry.stop();

    assert.equal(sent.length, 1);
  });
});
