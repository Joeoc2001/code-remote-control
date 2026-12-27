import { after, before, describe, it } from "node:test";
import assert from "node:assert/strict";
import type { Server } from "node:http";
import express, { type Response } from "express";
import { EVENT_STREAM_RECORDS_RETAINED, EVENT_STREAM_RETRY_MS, createEventStreamRouter, type EventStreamRecord } from "./event-stream.js";

describe("event stream route", () => {
  let server: Server;
  let origin: string;
  const clients = new Map<string, Response>();
  const lines: string[] = [];

  before(async () => {
    const app = express();
    app.use(
      createEventStreamRouter({
        addClient: (client) => clients.set(client.id, client.res),
        removeClient: (id) => clients.delete(id),
        log: (line) => lines.push(line),
        heartbeatMs: 50,
      }),
    );
    await new Promise<void>((resolve) => {
      server = app.listen(0, "127.0.0.1", () => resolve());
    });
    const address = server.address();
    if (address === null || typeof address === "string") throw new Error("no port");
    origin = `http://127.0.0.1:${address.port}`;
  });

  after(() => new Promise<void>((resolve) => server.close(() => resolve())));

  async function readUntil(reader: ReadableStreamDefaultReader<Uint8Array>, done: (text: string) => boolean): Promise<string> {
    const decoder = new TextDecoder();
    let text = "";
    while (!done(text)) {
      const chunk = await reader.read();
      assert.equal(chunk.done, false, `stream ended after ${JSON.stringify(text)}`);
      text += decoder.decode(chunk.value, { stream: true });
    }
    return text;
  }

  it("sends the retry interval and a heartbeat as soon as the stream opens, then heartbeats on the interval", async () => {
    const controller = new AbortController();
    const res = await fetch(`${origin}/api/events?session=s1&source=3`, { signal: controller.signal });
    assert.equal(res.status, 200);
    assert.equal(res.headers.get("content-type"), "text/event-stream");
    assert.equal(res.headers.get("cache-control"), "no-cache, no-transform");
    assert.equal(res.headers.get("x-accel-buffering"), "no");
    const reader = res.body!.getReader();

    const first = await readUntil(reader, (text) => text.includes("\n\n"));
    assert.equal(first, `retry: ${EVENT_STREAM_RETRY_MS}\nevent: heartbeat\ndata: {}\n\n`);
    assert.equal(clients.size, 1);

    const more = await readUntil(reader, (text) => text.split("event: heartbeat\n").length > 2);
    assert.match(more, /^event: heartbeat\ndata: \{\}\n\nevent: heartbeat\ndata: \{\}\n\n/);

    controller.abort();
    await reader.cancel().catch(() => undefined);
    const deadline = Date.now() + 2000;
    while (clients.size > 0) {
      assert.ok(Date.now() < deadline, "the closed stream was not removed");
      await new Promise((resolve) => setTimeout(resolve, 10));
    }
    const open = JSON.parse(lines.find((line) => line.startsWith("[event-stream] open "))!.slice("[event-stream] open ".length));
    assert.equal(open.session, "s1");
    assert.equal(open.source, "3");
    const close = JSON.parse(lines.find((line) => line.startsWith("[event-stream] close "))!.slice("[event-stream] close ".length));
    assert.ok(close.heartbeats >= 2);
  });

  async function streams(query = ""): Promise<EventStreamRecord[]> {
    return (await (await fetch(`${origin}/api/event-streams${query}`)).json()) as EventStreamRecord[];
  }

  async function waitUntil(condition: () => Promise<boolean>, what: string): Promise<void> {
    const deadline = Date.now() + 5000;
    while (!(await condition())) {
      assert.ok(Date.now() < deadline, `timed out waiting for ${what}`);
      await new Promise((resolve) => setTimeout(resolve, 10));
    }
  }

  it("lists open and closed streams, filtered by session", async () => {
    const closing = new AbortController();
    const staying = new AbortController();
    await fetch(`${origin}/api/events?session=listed&source=1`, { signal: closing.signal, headers: { "User-Agent": "Safari" } });
    const stayingOpen = await Promise.all([
      fetch(`${origin}/api/events?session=listed&source=2`, { signal: staying.signal }),
      fetch(`${origin}/api/events?session=other&source=1`, { signal: staying.signal }),
    ]);
    closing.abort();
    await waitUntil(async () => (await streams("?session=listed"))[0].closedAt !== null, "the first stream to close");
    await waitUntil(async () => (await streams("?session=listed"))[1].heartbeats > 0, "a heartbeat on the open stream");

    const [closed, open, ...rest] = await streams("?session=listed");
    assert.deepEqual(rest, []);
    assert.deepEqual([closed.source, closed.userAgent, closed.remote], ["1", "Safari", "127.0.0.1"]);
    assert.equal(closed.durationMs, closed.closedAt! - closed.openedAt);
    assert.equal(open.source, "2");
    assert.equal(open.closedAt, null);
    assert.ok(open.durationMs > 0);
    assert.ok((await streams()).some((stream) => stream.session === "other"));
    assert.ok(stayingOpen.every((res) => res.status === 200));
    assert.equal((await fetch(`${origin}/api/event-streams?session=a&session=b`)).status, 400);
    staying.abort();
  });

  it("bounds the list by forgetting the oldest closed streams, never an open one", async () => {
    const staying = new AbortController();
    const keptOpen = await fetch(`${origin}/api/events?session=kept-open`, { signal: staying.signal });
    for (let sent = 0; sent < EVENT_STREAM_RECORDS_RETAINED + 50; sent += 50) {
      await Promise.all(
        Array.from({ length: 50 }, async () => {
          const controller = new AbortController();
          await fetch(`${origin}/api/events?session=bulk`, { signal: controller.signal });
          controller.abort();
        }),
      );
    }
    await waitUntil(async () => clients.size === 1, "only the kept-open stream to remain");
    const last = await fetch(`${origin}/api/events?session=last`, { signal: staying.signal });

    const listed = await streams();
    assert.equal(listed.length, EVENT_STREAM_RECORDS_RETAINED);
    assert.equal(listed[0].session, "kept-open");
    assert.equal(listed.at(-1)?.session, "last");
    assert.deepEqual([keptOpen.status, last.status], [200, 200]);
    staying.abort();
  });

  it("answers a ping with an uncacheable 204", async () => {
    const res = await fetch(`${origin}/api/ping`);
    assert.equal(res.status, 204);
    assert.equal(res.headers.get("cache-control"), "no-store");
  });
});
