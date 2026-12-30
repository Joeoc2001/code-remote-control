import { describe, it } from "node:test";
import assert from "node:assert/strict";
import { once } from "node:events";
import { connect, type Socket } from "node:net";
import { startUiStub, type UiStub } from "./helpers/ui-stub.ts";

const SILENCE_LIMIT_MS = 25_000;
const HELLO = JSON.stringify({ type: "hello", pageId: "page", pageConnections: 1, lastEnd: null, hungHandshakes: 0, hiddenMs: 0 });

function maskedTextFrame(text: string): Buffer {
  const payload = Buffer.from(text);
  assert.ok(payload.length > 0 && payload.length < 126);
  return Buffer.concat([Buffer.from([0x81, 0x80 | payload.length, 0, 0, 0, 0]), payload]);
}

async function connectWithoutAnsweringPings(stub: UiStub): Promise<Socket> {
  const { hostname, port } = new URL(stub.origin);
  const socket = connect(Number(port), hostname);
  socket.on("error", () => {});
  await once(socket, "connect");
  socket.write(
    [
      "GET /api/realtime HTTP/1.1",
      `Host: ${hostname}:${port}`,
      "Connection: Upgrade",
      "Upgrade: websocket",
      "Sec-WebSocket-Version: 13",
      "Sec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==",
      "\r\n",
    ].join("\r\n"),
  );
  const [response] = (await once(socket, "data")) as [Buffer];
  assert.match(response.toString(), /^HTTP\/1\.1 101 /);
  socket.write(maskedTextFrame(HELLO));
  await ended(stub, "connect", 5000);
  return socket;
}

async function ended(stub: UiStub, event: string, timeoutMs: number): Promise<string | null> {
  const deadline = Date.now() + timeoutMs;
  while (!stub.connections.some((record) => record.event === event)) {
    assert.ok(Date.now() < deadline, `timed out waiting for the ${event}`);
    await new Promise((resolve) => setTimeout(resolve, 20));
  }
  return stub.connections.find((record) => record.event === event)!.reason;
}

async function withStub(run: (stub: UiStub) => Promise<void>): Promise<void> {
  const stub = await startUiStub();
  try {
    await run(stub);
  } finally {
    await stub.stop();
  }
}

describe("the server", { concurrency: true }, () => {
  it("drops a client it has not heard from for 25 s", () =>
    withStub(async (stub) => {
      const started = Date.now();
      const socket = await connectWithoutAnsweringPings(stub);
      socket.resume();
      assert.equal(await ended(stub, "disconnect", SILENCE_LIMIT_MS + 5000), "nothing received for 25 s");
      assert.ok(Date.now() - started >= SILENCE_LIMIT_MS);
      socket.destroy();
    }));

  it("keeps a client whose page is suspended in the background but whose browser still answers pings", () =>
    withStub(async (stub) => {
      const socket = new WebSocket(`${stub.origin.replace("http", "ws")}/api/realtime`);
      await once(socket, "open");
      socket.send(HELLO);
      await new Promise((resolve) => setTimeout(resolve, SILENCE_LIMIT_MS + 5000));
      assert.deepEqual(stub.connections.map(({ event }) => event), ["connect"]);
      socket.close();
    }));

  it("drops a client that stops reading", () =>
    withStub(async (stub) => {
      const socket = await connectWithoutAnsweringPings(stub);
      socket.pause();
      const id = "x".repeat(4000);
      for (let index = 0; index < 10_000; index += 1) stub.sendEvent("container-removed", { id });
      assert.equal(await ended(stub, "disconnect", 20_000), "the client stopped reading");
      socket.destroy();
    }));
});
