import { after, before, describe, it } from "node:test";
import assert from "node:assert/strict";
import type { Server } from "node:http";
import express, { type Response } from "express";
import { EVENT_STREAM_RETRY_MS, createEventStreamRouter } from "./event-stream.js";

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
});
