import { afterEach, beforeEach, describe, mock, test } from "node:test";
import assert from "node:assert/strict";
import {
  CONNECT_TIMEOUT_MS,
  ESCALATE_AFTER_TIMEOUTS,
  LIVENESS_CHECK_MS,
  RESUME_RECONNECT_MS,
  RETRY_CAP_MS,
  STALE_STREAM_MS,
  openEventStream,
  retryDelayMs,
  type EventSourceLike,
  type ProbeResult,
} from "../packages/client/src/eventStream.ts";

class FakeEventSource implements EventSourceLike {
  readyState = 0;
  onopen: ((event: Event) => void) | null = null;
  onerror: ((event: Event) => void) | null = null;
  closed = false;
  private readonly listeners = new Map<string, ((event: MessageEvent) => void)[]>();

  addEventListener(type: string, listener: (event: MessageEvent) => void): void {
    this.listeners.set(type, [...(this.listeners.get(type) ?? []), listener]);
  }

  close(): void {
    this.closed = true;
    this.readyState = 2;
  }

  open(): void {
    this.readyState = 1;
    this.onopen?.(new Event("open"));
  }

  fail(readyState: 0 | 2): void {
    this.readyState = readyState;
    this.onerror?.(new Event("error"));
  }

  emit(type: string, data: string): void {
    for (const listener of this.listeners.get(type) ?? []) listener(new MessageEvent(type, { data }));
  }
}

class FakeDocument extends EventTarget {
  hidden = false;
}

function pageShow(persisted: boolean): Event {
  const event = new Event("pageshow");
  Object.defineProperty(event, "persisted", { value: persisted });
  return event;
}

const PROBE_OK: ProbeResult = { ok: true, status: 204, durationMs: 20, error: null };
const PROBE_FAILED: ProbeResult = { ok: false, status: null, durationMs: 5000, error: "TimeoutError: timed out" };

function setup(probeResult: ProbeResult = PROBE_FAILED) {
  const sources: FakeEventSource[] = [];
  const window = new EventTarget();
  const document = new FakeDocument();
  const statuses: string[] = [];
  const received: string[] = [];
  const logs: { type: string; detail: Record<string, unknown> }[] = [];
  const calls = { probes: 0, reloads: 0 };
  const unsubscribe = openEventStream(
    {
      createSource: () => {
        const source = new FakeEventSource();
        sources.push(source);
        return source;
      },
      window,
      document,
      now: () => Date.now(),
      log: (type, detail) => logs.push({ type, detail }),
      probe: async () => {
        calls.probes += 1;
        return probeResult;
      },
      reload: () => {
        calls.reloads += 1;
        return true;
      },
    },
    { "task-updated": (data) => received.push(data) },
    {
      onOpen: (reopened) => statuses.push(reopened ? "reopened" : "opened"),
      onError: () => statuses.push("error"),
    },
  );
  const latest = () => sources[sources.length - 1];
  return { sources, latest, window, document, statuses, received, logs, calls, unsubscribe };
}

describe("event stream reconnects", () => {
  beforeEach(() => mock.timers.enable({ apis: ["setTimeout", "setInterval", "Date"], now: 1_000_000 }));
  afterEach(() => mock.timers.reset());

  test("retry delay doubles from one second up to the cap", () => {
    assert.deepEqual([0, 1, 2, 3, 4, 5, 10].map(retryDelayMs), [1000, 2000, 4000, 8000, 10000, 10000, 10000]);
    assert.equal(RETRY_CAP_MS, 10000);
  });

  test("delivers named events and reports the first open as not a reconnect", () => {
    const stream = setup();
    stream.latest().open();
    stream.latest().emit("task-updated", '{"id":"t"}');

    assert.deepEqual(stream.statuses, ["opened"]);
    assert.deepEqual(stream.received, ['{"id":"t"}']);
  });

  test("gives a browser-managed reconnect the connect timeout, then replaces the source", () => {
    const stream = setup();
    stream.latest().open();
    stream.latest().fail(0);
    mock.timers.tick(CONNECT_TIMEOUT_MS);

    assert.equal(stream.sources.length, 1);
    assert.deepEqual(stream.statuses, ["opened", "error"]);

    mock.timers.tick(LIVENESS_CHECK_MS);
    assert.equal(stream.sources[0].closed, true);
    mock.timers.tick(retryDelayMs(0));
    assert.equal(stream.sources.length, 2);
    stream.latest().open();
    assert.deepEqual(stream.statuses, ["opened", "error", "error", "reopened"]);
  });

  test("keeps a browser-managed reconnect that opens within the connect timeout", () => {
    const stream = setup();
    stream.latest().open();
    stream.latest().fail(0);
    mock.timers.tick(CONNECT_TIMEOUT_MS - LIVENESS_CHECK_MS);
    stream.latest().open();
    mock.timers.tick(CONNECT_TIMEOUT_MS * 3);

    assert.equal(stream.sources.length, 1);
    assert.deepEqual(stream.statuses, ["opened", "error", "reopened"]);
  });

  function hangUntilTimeout(stream: ReturnType<typeof setup>): void {
    const hung = stream.latest();
    for (let elapsed = 0; !hung.closed; elapsed += LIVENESS_CHECK_MS) {
      assert.ok(elapsed <= CONNECT_TIMEOUT_MS + LIVENESS_CHECK_MS, "the hung source was not closed");
      mock.timers.tick(LIVENESS_CHECK_MS);
    }
  }

  const settle = () => new Promise((resolve) => setImmediate(resolve));

  test("reports a source that hangs without opening or erroring, and backs off between attempts", () => {
    const stream = setup();
    mock.timers.tick(CONNECT_TIMEOUT_MS);
    assert.deepEqual(stream.statuses, []);
    for (let attempt = 0; attempt < 5; attempt++) {
      hangUntilTimeout(stream);
      assert.equal(stream.statuses.length, attempt + 1);
      const { length } = stream.sources;
      mock.timers.tick(retryDelayMs(attempt) - 1);
      assert.equal(stream.sources.length, length, `attempt ${attempt} retried early`);
      mock.timers.tick(1);
      assert.equal(stream.sources.length, length + 1);
    }
    stream.latest().open();
    assert.deepEqual(stream.statuses, ["error", "error", "error", "error", "error", "opened"]);

    stream.latest().fail(0);
    hangUntilTimeout(stream);
    assert.equal(stream.logs.findLast((log) => log.type === "event-stream-retry-scheduled")?.detail.delayMs, 1000, "opening resets the backoff");
  });

  test("a revive during the backoff reconnects at once and resets it", () => {
    const stream = setup();
    for (let attempt = 0; attempt < 2; attempt++) {
      hangUntilTimeout(stream);
      mock.timers.tick(retryDelayMs(attempt));
    }
    hangUntilTimeout(stream);
    const { length } = stream.sources;
    stream.document.dispatchEvent(new Event("visibilitychange"));
    assert.equal(stream.sources.length, length + 1);
    hangUntilTimeout(stream);
    assert.equal(stream.logs.findLast((log) => log.type === "event-stream-retry-scheduled")?.detail.delayMs, 1000);
  });

  async function timeOut(stream: ReturnType<typeof setup>, times: number): Promise<void> {
    for (let i = 0; i < times; i++) {
      hangUntilTimeout(stream);
      await settle();
      mock.timers.tick(RETRY_CAP_MS);
    }
  }

  test("probes on every timeout and reloads after three when ordinary requests work", async () => {
    const stream = setup(PROBE_OK);
    await timeOut(stream, ESCALATE_AFTER_TIMEOUTS - 1);
    assert.deepEqual(stream.calls, { probes: 2, reloads: 0 });
    assert.deepEqual(stream.logs.find((log) => log.type === "event-stream-probe")?.detail, { source: 1, ...PROBE_OK });

    await timeOut(stream, 1);
    assert.deepEqual(stream.calls, { probes: 3, reloads: 1 });
    assert.deepEqual(stream.logs.find((log) => log.type === "event-stream-escalate")?.detail, { source: 3, timeouts: 3, reloading: true });
  });

  test("never reloads while the probe fails too", async () => {
    const stream = setup(PROBE_FAILED);
    await timeOut(stream, 6);
    assert.deepEqual(stream.calls, { probes: 6, reloads: 0 });
  });

  test("an open or an error between timeouts restarts the count towards a reload", async () => {
    for (const interrupt of [(source: FakeEventSource) => source.open(), () => undefined]) {
      const stream = setup(PROBE_OK);
      await timeOut(stream, 2);
      interrupt(stream.latest());
      stream.latest().fail(0);
      await timeOut(stream, 2);
      assert.equal(stream.calls.reloads, 0);
      await timeOut(stream, 1);
      assert.equal(stream.calls.reloads, 1);
      stream.unsubscribe();
    }
  });

  test("does not reload a page that was hidden or unsubscribed before the probe answered", async () => {
    for (const leave of [
      (stream: ReturnType<typeof setup>) => void (stream.document.hidden = true),
      (stream: ReturnType<typeof setup>) => stream.unsubscribe(),
    ]) {
      const stream = setup(PROBE_OK);
      await timeOut(stream, 2);
      hangUntilTimeout(stream);
      leave(stream);
      await settle();
      assert.deepEqual(stream.calls, { probes: 3, reloads: 0 });
      stream.unsubscribe();
    }
  });

  test("recovers from WiFi going off on a visible page when the browser's own reconnect and the first revive both hang", () => {
    const stream = setup();
    stream.latest().open();
    stream.latest().fail(0);
    stream.window.dispatchEvent(new Event("offline"));
    mock.timers.tick(5 * 60_000);
    const whileOffline = stream.sources.length;
    assert.ok(whileOffline > 1, "hung sources are replaced while offline");
    assert.ok(stream.sources.slice(0, -1).every((source) => source.closed));

    stream.window.dispatchEvent(new Event("online"));
    assert.equal(stream.sources.length, whileOffline + 1, "coming online reconnects at once");
    mock.timers.tick(CONNECT_TIMEOUT_MS + LIVENESS_CHECK_MS);
    mock.timers.tick(retryDelayMs(0));
    assert.equal(stream.sources.length, whileOffline + 2, "the hung revive is replaced");

    stream.latest().open();
    assert.equal(stream.statuses.at(-1), "reopened");
  });

  test("replaces an open stream with a fresh heartbeat when the page returns after a long hide", () => {
    const stream = setup();
    stream.latest().open();
    stream.document.hidden = true;
    stream.document.dispatchEvent(new Event("visibilitychange"));
    mock.timers.setTime(Date.now() + RESUME_RECONNECT_MS + 1);
    stream.latest().emit("heartbeat", "{}");
    stream.document.hidden = false;
    stream.document.dispatchEvent(new Event("visibilitychange"));

    assert.equal(stream.sources.length, 2);
    assert.equal(stream.sources[0].closed, true);
    stream.latest().open();
    assert.deepEqual(stream.statuses, ["opened", "reopened"]);
  });

  test("keeps an open stream when the page returns after a short hide", () => {
    const stream = setup();
    stream.latest().open();
    stream.document.hidden = true;
    stream.document.dispatchEvent(new Event("visibilitychange"));
    mock.timers.setTime(Date.now() + 10_000);
    stream.document.hidden = false;
    stream.document.dispatchEvent(new Event("visibilitychange"));
    mock.timers.tick(LIVENESS_CHECK_MS);

    assert.equal(stream.sources.length, 1);
  });

  test("replaces an open stream restored from the back-forward cache after a long hide", () => {
    const stream = setup();
    stream.latest().open();
    stream.window.dispatchEvent(new Event("pagehide"));
    mock.timers.setTime(Date.now() + RESUME_RECONNECT_MS + 1);
    stream.window.dispatchEvent(pageShow(true));

    assert.equal(stream.sources.length, 2);
  });

  test("replaces the stream when its timers were suspended while the page stayed visible", () => {
    const stream = setup();
    stream.latest().open();
    mock.timers.setTime(Date.now() + RESUME_RECONNECT_MS);
    stream.latest().emit("heartbeat", "{}");
    mock.timers.tick(LIVENESS_CHECK_MS);

    assert.equal(stream.sources.length, 2);
    assert.equal(stream.logs.find((log) => log.type === "event-stream-connect" && log.detail.source === 2)?.detail.reason, "suspended");
  });

  test("does not replace sources from the liveness check while the page is hidden", () => {
    const stream = setup();
    stream.latest().open();
    stream.latest().fail(0);
    stream.document.hidden = true;
    stream.document.dispatchEvent(new Event("visibilitychange"));
    mock.timers.tick(STALE_STREAM_MS * 4);

    assert.equal(stream.sources.length, 1);
    stream.document.hidden = false;
    stream.document.dispatchEvent(new Event("visibilitychange"));
    assert.equal(stream.sources.length, 2);
  });

  test("recreates a source the browser gave up on, with doubling backoff, and reports the reconnect", () => {
    const stream = setup();
    stream.latest().open();

    stream.latest().fail(2);
    mock.timers.tick(999);
    assert.equal(stream.sources.length, 1);
    mock.timers.tick(1);
    assert.equal(stream.sources.length, 2);

    stream.latest().fail(2);
    mock.timers.tick(1999);
    assert.equal(stream.sources.length, 2);
    mock.timers.tick(1);
    assert.equal(stream.sources.length, 3);

    stream.latest().open();
    assert.deepEqual(stream.statuses, ["opened", "error", "error", "reopened"]);

    stream.latest().fail(2);
    mock.timers.tick(1000);
    assert.equal(stream.sources.length, 4, "a successful open resets the backoff");
  });

  test("keeps retrying a source that never opens, capped at ten seconds", () => {
    const stream = setup();
    for (let i = 0; i < 6; i++) {
      stream.latest().fail(2);
      mock.timers.tick(retryDelayMs(i));
    }
    assert.equal(stream.sources.length, 7);

    stream.latest().fail(2);
    mock.timers.tick(RETRY_CAP_MS - 1);
    assert.equal(stream.sources.length, 7);
    mock.timers.tick(1);
    assert.equal(stream.sources.length, 8);
  });

  test("reconnects at once when the page becomes visible with a stale heartbeat", () => {
    const stream = setup();
    stream.latest().open();
    stream.document.hidden = true;
    stream.document.dispatchEvent(new Event("visibilitychange"));
    mock.timers.setTime(Date.now() + STALE_STREAM_MS + 1);
    stream.document.dispatchEvent(new Event("visibilitychange"));
    assert.equal(stream.sources.length, 1, "no reconnect while still hidden");

    stream.document.hidden = false;
    stream.document.dispatchEvent(new Event("visibilitychange"));

    assert.equal(stream.sources.length, 2);
    assert.equal(stream.sources[0].closed, true);
    stream.latest().open();
    assert.deepEqual(stream.statuses, ["opened", "reopened"]);
  });

  test("replaces an open stream with a fresh heartbeat when the network comes back on a visible page", () => {
    const stream = setup();
    stream.latest().open();
    stream.latest().emit("heartbeat", "{}");
    stream.window.dispatchEvent(new Event("offline"));
    stream.window.dispatchEvent(new Event("online"));

    assert.equal(stream.sources.length, 2);
    assert.equal(stream.sources[0].closed, true);
    stream.latest().open();
    stream.window.dispatchEvent(new Event("online"));
    assert.equal(stream.sources.length, 2, "a later online without offline keeps the new stream");
  });

  test("keeps a healthy open stream on online without a preceding offline", () => {
    const stream = setup();
    stream.latest().open();
    stream.latest().emit("heartbeat", "{}");
    stream.window.dispatchEvent(new Event("online"));

    assert.equal(stream.sources.length, 1);
    assert.equal(stream.sources[0].closed, false);
  });

  test("keeps a healthy stream when the page becomes visible with a fresh heartbeat", () => {
    const stream = setup();
    stream.latest().open();
    mock.timers.setTime(Date.now() + STALE_STREAM_MS - 10);
    stream.latest().emit("heartbeat", "{}");
    mock.timers.setTime(Date.now() + 20);
    stream.document.dispatchEvent(new Event("visibilitychange"));
    stream.window.dispatchEvent(new Event("online"));
    stream.window.dispatchEvent(pageShow(true));

    assert.equal(stream.sources.length, 1);
  });

  test("reconnects at once on visibility, online or a back-forward cache restore when the source is not open", () => {
    for (const trigger of ["visibilitychange", "online", "pageshow"] as const) {
      const stream = setup();
      stream.latest().open();
      stream.latest().fail(2);

      if (trigger === "visibilitychange") stream.document.dispatchEvent(new Event(trigger));
      if (trigger === "online") stream.window.dispatchEvent(new Event(trigger));
      if (trigger === "pageshow") stream.window.dispatchEvent(pageShow(true));

      assert.equal(stream.sources.length, 2, trigger);
      mock.timers.tick(RETRY_CAP_MS);
      assert.equal(stream.sources.length, 2, `${trigger} cancels the pending retry`);
      stream.unsubscribe();
    }
  });

  test("ignores a pageshow that is not a back-forward cache restore", () => {
    const stream = setup();
    stream.latest().fail(2);
    stream.window.dispatchEvent(pageShow(false));

    assert.equal(stream.sources.length, 1);
  });

  test("recreates a visible stream that stops receiving heartbeats", () => {
    const stream = setup();
    stream.latest().open();
    for (let elapsed = 0; elapsed <= STALE_STREAM_MS - LIVENESS_CHECK_MS; elapsed += LIVENESS_CHECK_MS) {
      mock.timers.tick(LIVENESS_CHECK_MS);
    }
    assert.equal(stream.sources.length, 1);

    mock.timers.tick(LIVENESS_CHECK_MS);
    assert.equal(stream.sources.length, 2);
    assert.equal(stream.sources[0].closed, true);
  });

  test("any event counts as a sign of life", () => {
    const stream = setup();
    stream.latest().open();
    for (let i = 0; i < 20; i++) {
      mock.timers.tick(LIVENESS_CHECK_MS);
      stream.latest().emit("task-updated", "{}");
    }
    assert.equal(stream.sources.length, 1);
  });

  test("ignores an error a replaced source delivers after its replacement opened", () => {
    const stream = setup();
    stream.latest().open();
    stream.document.hidden = true;
    stream.document.dispatchEvent(new Event("visibilitychange"));
    mock.timers.setTime(Date.now() + RESUME_RECONNECT_MS + 9_000);
    stream.document.hidden = false;
    stream.document.dispatchEvent(new Event("visibilitychange"));
    const [replaced, replacement] = stream.sources;
    replacement.open();
    replaced.readyState = 0;
    replaced.onerror?.(new Event("error"));
    replaced.readyState = 2;
    replaced.onerror?.(new Event("error"));
    mock.timers.tick(RETRY_CAP_MS + LIVENESS_CHECK_MS);

    assert.deepEqual(stream.statuses, ["opened", "reopened"]);
    assert.equal(stream.sources.length, 2);
    assert.equal(replacement.closed, false);
    assert.deepEqual(
      stream.logs.filter((log) => log.type === "event-stream-error").map((log) => log.detail.current),
      [false, false],
    );
  });

  test("ignores the open and events of a replaced source", () => {
    const stream = setup();
    stream.latest().fail(0);
    mock.timers.tick(CONNECT_TIMEOUT_MS + LIVENESS_CHECK_MS);
    mock.timers.tick(retryDelayMs(0));
    const [replaced, replacement] = stream.sources;
    replaced.onopen?.(new Event("open"));
    replaced.emit("task-updated", '{"id":"stale"}');
    replaced.emit("heartbeat", "{}");

    assert.deepEqual(stream.statuses, ["error", "error"]);
    assert.deepEqual(stream.received, []);
    replacement.open();
    replacement.emit("task-updated", '{"id":"live"}');
    assert.deepEqual(stream.statuses, ["error", "error", "opened"]);
    assert.deepEqual(stream.received, ['{"id":"live"}']);
  });

  test("recovers the resume order an iPhone reported: visible first, then the frozen source's error", () => {
    const stream = setup();
    stream.latest().open();
    stream.document.hidden = true;
    stream.document.dispatchEvent(new Event("visibilitychange"));
    mock.timers.setTime(Date.now() + 38_900);
    stream.document.hidden = false;
    stream.document.dispatchEvent(new Event("visibilitychange"));
    stream.sources[0].fail(0);

    assert.equal(stream.sources.length, 2);
    assert.equal(stream.sources[0].closed, true);
    stream.latest().open();
    assert.equal(stream.statuses.at(-1), "reopened");
    mock.timers.tick(CONNECT_TIMEOUT_MS + LIVENESS_CHECK_MS);
    assert.equal(stream.sources.length, 2);
  });

  test("recovers the resume order an iPhone reported: suspended liveness tick, then error, then visible", () => {
    const stream = setup();
    stream.latest().open();
    stream.document.hidden = true;
    stream.document.dispatchEvent(new Event("visibilitychange"));
    mock.timers.setTime(Date.now() + 44_000);
    mock.timers.tick(LIVENESS_CHECK_MS);
    assert.equal(stream.sources.length, 1);

    stream.document.hidden = false;
    stream.latest().fail(0);
    stream.document.dispatchEvent(new Event("visibilitychange"));

    assert.equal(stream.sources.length, 2);
    stream.latest().open();
    assert.deepEqual(stream.statuses, ["opened", "error", "reopened"]);
    mock.timers.tick(CONNECT_TIMEOUT_MS + LIVENESS_CHECK_MS);
    assert.equal(stream.sources.length, 2);
  });

  test("stops reconnecting and closes the source after unsubscribe", () => {
    const stream = setup();
    stream.latest().open();
    stream.latest().fail(2);
    stream.unsubscribe();

    mock.timers.tick(STALE_STREAM_MS * 4);
    stream.document.dispatchEvent(new Event("visibilitychange"));
    stream.window.dispatchEvent(new Event("online"));
    stream.window.dispatchEvent(pageShow(true));

    assert.equal(stream.sources.length, 1);
    assert.equal(stream.sources[0].closed, true);
  });
});

describe("event stream telemetry", () => {
  beforeEach(() => mock.timers.enable({ apis: ["setTimeout", "setInterval", "Date"], now: 1_000_000 }));
  afterEach(() => mock.timers.reset());

  test("records each source's lifecycle with its id, state and the reason it was replaced", () => {
    const stream = setup();
    mock.timers.tick(250);
    stream.latest().open();
    stream.latest().fail(2);
    mock.timers.tick(1000);

    assert.deepEqual(stream.logs, [
      { type: "event-stream-connect", detail: { source: 1, reason: "initial", attempt: 0 } },
      { type: "event-stream-open", detail: { source: 1, current: true, reopened: false, connectingMs: 250 } },
      { type: "event-stream-error", detail: { source: 1, current: true, readyState: 2, silentMs: 0 } },
      { type: "event-stream-retry-scheduled", detail: { source: 1, attempt: 0, delayMs: 1000 } },
      { type: "event-stream-replace", detail: { source: 1, readyState: 2, silentMs: 1000, reason: "retry" } },
      { type: "event-stream-connect", detail: { source: 2, reason: "retry", attempt: 1 } },
    ]);
  });

  test("records why a page resume did or did not reconnect", () => {
    const stream = setup();
    stream.latest().open();
    stream.latest().fail(0);
    stream.window.dispatchEvent(new Event("offline"));
    stream.document.hidden = true;
    stream.document.dispatchEvent(new Event("visibilitychange"));
    stream.document.hidden = false;
    stream.document.dispatchEvent(new Event("visibilitychange"));

    const resumeLogs = stream.logs.filter((log) => log.type === "event-stream-offline" || log.type === "event-stream-revive-check");
    assert.deepEqual(resumeLogs, [
      { type: "event-stream-offline", detail: { source: 1, readyState: 0, silentMs: 0 } },
      {
        type: "event-stream-revive-check",
        detail: { trigger: "visibilitychange", source: 1, readyState: 0, silentMs: 0, hiddenForMs: 0, offlineSeen: true, retryPending: false, reconnect: false },
      },
      {
        type: "event-stream-revive-check",
        detail: { trigger: "visibilitychange", source: 1, readyState: 0, silentMs: 0, hiddenForMs: 0, offlineSeen: true, retryPending: false, reconnect: true },
      },
    ]);
  });

  test("records a liveness check only when the source is not healthy or the timer was suspended", () => {
    const stream = setup();
    stream.latest().open();
    mock.timers.tick(LIVENESS_CHECK_MS);
    assert.equal(stream.logs.filter((log) => log.type === "event-stream-liveness").length, 0);

    stream.latest().fail(0);
    mock.timers.tick(LIVENESS_CHECK_MS);
    assert.deepEqual(stream.logs.filter((log) => log.type === "event-stream-liveness").at(-1), {
      type: "event-stream-liveness",
      detail: {
        source: 1,
        readyState: 0,
        silentMs: 2 * LIVENESS_CHECK_MS,
        connectingMs: LIVENESS_CHECK_MS,
        sinceLastCheckMs: LIVENESS_CHECK_MS,
        retryPending: false,
        reconnect: null,
      },
    });
  });
});
