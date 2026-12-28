import { describe, it } from "node:test";
import assert from "node:assert/strict";
import { PassThrough } from "node:stream";
import { setImmediate as tick } from "node:timers/promises";
import { SocketStreams, relay } from "./socket-streams.js";

function source() {
  const state = { disposed: 0 };
  return { state, dispose: async () => void (state.disposed += 1) };
}

describe("SocketStreams", () => {
  it("disposes a source that finishes opening after its stream was closed", async () => {
    const streams = new SocketStreams<ReturnType<typeof source>>();
    const opened = source();
    let finishOpening = (): void => {};
    const opening = streams.open(1, () => new Promise((resolve) => (finishOpening = () => resolve(opened))));

    assert.equal(streams.close(1), true);
    finishOpening();

    assert.equal(await opening, null);
    await streams.settled();
    assert.equal(opened.state.disposed, 1);
    assert.equal(streams.get(1), null);
  });

  it("disposes each source once, however often it is closed", async () => {
    const streams = new SocketStreams<ReturnType<typeof source>>();
    const [first, second] = [source(), source()];
    await streams.open(1, async () => first);
    await streams.open(2, async () => second);

    assert.equal(streams.close(1), true);
    assert.equal(streams.close(1), false);
    streams.closeAll();
    streams.closeAll();
    await streams.settled();

    assert.deepEqual([first.state.disposed, second.state.disposed], [1, 1]);
  });

  it("refuses to open a stream id twice and frees the id when opening fails", async () => {
    const streams = new SocketStreams<ReturnType<typeof source>>();
    await assert.rejects(streams.open(1, async () => { throw new Error("no such container"); }), /no such container/);
    await streams.open(1, async () => source());
    await assert.rejects(streams.open(1, async () => source()), /already open/);
  });
});

describe("relay", () => {
  it("stops reading while the client has not acknowledged, then delivers the rest in order", async () => {
    const readable = new PassThrough({ objectMode: true, highWaterMark: 1000 });
    const received: number[] = [];
    const acknowledgements: Array<() => void> = [];
    relay<number>(readable, (chunk, done) => {
      received.push(chunk);
      acknowledgements.push(done);
    });
    for (let i = 0; i < 100; i++) readable.write(i);
    await tick();
    const heldAt = received.length;
    await tick();
    assert.equal(received.length, heldAt);
    assert.ok(heldAt < 100, "the relay ignored a client that acknowledged nothing");

    while (received.length < 100) {
      assert.ok(acknowledgements.length > 0, "the relay never resumed");
      acknowledgements.shift()!();
      await tick();
    }
    assert.deepEqual(received, [...Array(100).keys()]);
  });
});
