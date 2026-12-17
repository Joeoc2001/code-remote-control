import { afterEach, beforeEach, describe, mock, test } from "node:test";
import assert from "node:assert/strict";
import {
  LIVENESS_CHECK_MS,
  RETRY_CAP_MS,
  STALE_STREAM_MS,
  openEventStream,
  retryDelayMs,
  type EventSourceLike,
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

function setup() {
  const sources: FakeEventSource[] = [];
  const window = new EventTarget();
  const document = new FakeDocument();
  const statuses: string[] = [];
  const received: string[] = [];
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
    },
    { "task-updated": (data) => received.push(data) },
    {
      onOpen: (reopened) => statuses.push(reopened ? "reopened" : "opened"),
      onError: () => statuses.push("error"),
    },
  );
  const latest = () => sources[sources.length - 1];
  return { sources, latest, window, document, statuses, received, unsubscribe };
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

  test("leaves a browser-managed reconnect alone while the source is still CONNECTING", () => {
    const stream = setup();
    stream.latest().open();
    stream.latest().fail(0);
    mock.timers.tick(RETRY_CAP_MS * 2);

    assert.equal(stream.sources.length, 1);
    assert.deepEqual(stream.statuses, ["opened", "error"]);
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
