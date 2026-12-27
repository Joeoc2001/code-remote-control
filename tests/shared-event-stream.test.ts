import { afterEach, beforeEach, describe, mock, test } from "node:test";
import assert from "node:assert/strict";
import { DOWN_INDICATION_DELAY_MS, createConnectionIndicator } from "../packages/client/src/connectionIndicator.ts";
import { RELOAD_INTERVAL_MS, claimReload } from "../packages/client/src/reloadGuard.ts";
import { CLOSE_GRACE_MS, createSharedEventStream, type StreamSink } from "../packages/client/src/sharedEventStream.ts";
import { parseTerminalTelemetry } from "../packages/client/src/terminalTelemetry.ts";

function setup() {
  const streams: { sink: StreamSink; closed: boolean }[] = [];
  const subscribeSink = createSharedEventStream((sink) => {
    const stream = { sink, closed: false };
    streams.push(stream);
    return () => {
      stream.closed = true;
    };
  });
  const subscribe = () => {
    const received: string[] = [];
    const unsubscribe = subscribeSink({
      onEvent: (type, data) => received.push(`${type}:${data}`),
      onReopen: () => received.push("reopen"),
      onConnectionChange: (connected) => received.push(`connected=${connected}`),
    });
    return { received, unsubscribe };
  };
  return { streams, subscribe };
}

describe("shared event stream", () => {
  beforeEach(() => mock.timers.enable({ apis: ["setTimeout"] }));
  afterEach(() => mock.timers.reset());

  test("two subscribers share one stream and both hear events and reconnects", () => {
    const { streams, subscribe } = setup();
    const first = subscribe();
    const second = subscribe();
    assert.equal(streams.length, 1);

    streams[0].sink.onConnectionChange(true);
    streams[0].sink.onEvent("task-updated", "{}");
    streams[0].sink.onReopen();
    for (const { received } of [first, second]) assert.deepEqual(received, ["connected=true", "task-updated:{}", "reopen"]);

    first.unsubscribe();
    mock.timers.tick(CLOSE_GRACE_MS * 2);
    streams[0].sink.onEvent("task-removed", "{}");
    assert.equal(streams[0].closed, false);
    assert.equal(first.received.length, 3);
    assert.equal(second.received.length, 4);
  });

  test("a route change keeps the stream and tells the new page its state", () => {
    const { streams, subscribe } = setup();
    const home = subscribe();
    streams[0].sink.onConnectionChange(true);
    home.unsubscribe();
    mock.timers.tick(CLOSE_GRACE_MS - 1);
    const tasks = subscribe();
    mock.timers.tick(CLOSE_GRACE_MS * 2);
    assert.equal(streams.length, 1);
    assert.equal(streams[0].closed, false);
    assert.deepEqual(tasks.received, ["connected=true"]);

    streams[0].sink.onConnectionChange(false);
    tasks.unsubscribe();
    assert.deepEqual(subscribe().received, ["connected=false"]);
  });

  test("the last unsubscribe closes the stream after the grace period, and a later subscribe opens a new one", () => {
    const { streams, subscribe } = setup();
    const page = subscribe();
    streams[0].sink.onConnectionChange(true);
    page.unsubscribe();
    page.unsubscribe();
    mock.timers.tick(CLOSE_GRACE_MS - 1);
    assert.equal(streams[0].closed, false);
    mock.timers.tick(1);
    assert.equal(streams[0].closed, true);

    assert.deepEqual(subscribe().received, []);
    assert.equal(streams.length, 2);
  });
});

describe("connection indicator", () => {
  beforeEach(() => mock.timers.enable({ apis: ["setTimeout"] }));
  afterEach(() => mock.timers.reset());

  function indicate() {
    const document = Object.assign(new EventTarget(), { hidden: false });
    const changes: boolean[] = [];
    const indicator = createConnectionIndicator(document, (connected) => changes.push(connected));
    const setHidden = (hidden: boolean) => {
      document.hidden = hidden;
      document.dispatchEvent(new Event("visibilitychange"));
    };
    return { changes, indicator, setHidden };
  }

  test("reports a stream only once it has been down for the delay, however often it errors", () => {
    const { changes, indicator } = indicate();
    indicator.down();
    mock.timers.tick(DOWN_INDICATION_DELAY_MS - 1);
    indicator.down();
    assert.deepEqual(changes, []);
    mock.timers.tick(1);
    assert.deepEqual(changes, [false]);
    indicator.up();
    assert.deepEqual(changes, [false, true]);
  });

  test("stays quiet when the stream comes back within the delay", () => {
    const { changes, indicator } = indicate();
    indicator.down();
    mock.timers.tick(DOWN_INDICATION_DELAY_MS - 1);
    indicator.up();
    mock.timers.tick(DOWN_INDICATION_DELAY_MS * 2);
    assert.deepEqual(changes, [true]);
  });

  test("counts only visible time, starting afresh when the page returns", () => {
    const { changes, indicator, setHidden } = indicate();
    indicator.down();
    setHidden(true);
    indicator.down();
    mock.timers.tick(DOWN_INDICATION_DELAY_MS * 10);
    setHidden(false);
    mock.timers.tick(DOWN_INDICATION_DELAY_MS - 1);
    assert.deepEqual(changes, []);
    mock.timers.tick(1);
    assert.deepEqual(changes, [false]);
  });

  test("goes silent once stopped", () => {
    const { changes, indicator, setHidden } = indicate();
    indicator.down();
    indicator.stop();
    setHidden(false);
    mock.timers.tick(DOWN_INDICATION_DELAY_MS * 2);
    assert.deepEqual(changes, []);
  });
});

test("a reload can be claimed once per minute", () => {
  const values = new Map<string, string>();
  const storage = { getItem: (key: string) => values.get(key) ?? null, setItem: (key: string, value: string) => void values.set(key, value) };
  assert.equal(claimReload(storage, 1_000_000), true);
  assert.equal(claimReload(storage, 1_000_000 + RELOAD_INTERVAL_MS - 1), false);
  assert.equal(claimReload(storage, 1_000_000 + RELOAD_INTERVAL_MS), true);
});

test("terminal telemetry is accepted only from the terminal's own origin and window, in a shape the server stores", () => {
  const frame = {};
  const origin = "https://box.example.test";
  const data = { type: "crc-terminal-telemetry", event: "socket-close", detail: { code: 1006 } };
  const parse = (message: object) => parseTerminalTelemetry({ origin, source: frame as Window, data, ...message }, origin, frame);

  assert.deepEqual(parse({}), { type: "terminal-socket-close", detail: { code: 1006 } });
  for (const rejected of [
    { origin: "https://evil.example.test" },
    { source: {} },
    { data: null },
    { data: "crc-terminal-telemetry" },
    { data: { ...data, type: "other" } },
    { data: { ...data, event: 3 } },
    { data: { ...data, detail: { nested: {} } } },
    { data: { ...data, detail: undefined } },
  ]) {
    assert.equal(parse(rejected), null, JSON.stringify(rejected));
  }
});
