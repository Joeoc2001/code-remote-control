import { afterEach, describe, it, mock } from "node:test";
import assert from "node:assert/strict";
import { createServer, request, type IncomingMessage, type Server } from "node:http";
import { createServer as createTcpServer, type Server as TcpServer, type Socket } from "node:net";
import { once } from "node:events";
import { createTargetResolver, createWsUpgradeHandler, type WsUpgradeOptions } from "./proxy.js";

const servers: (Server | TcpServer)[] = [];

afterEach(async () => {
  for (const server of servers.splice(0)) {
    if ("closeAllConnections" in server) server.closeAllConnections();
    await new Promise<void>((resolve) => server.close(() => resolve()));
  }
  mock.restoreAll();
});

async function listen<T extends Server | TcpServer>(server: T): Promise<number> {
  servers.push(server);
  server.listen(0, "127.0.0.1");
  await once(server, "listening");
  const address = server.address();
  if (address === null || typeof address === "string") throw new Error("server has no port");
  return address.port;
}

async function startFrontServer(options: Partial<WsUpgradeOptions> & Pick<WsUpgradeOptions, "resolveTarget">) {
  const handler = createWsUpgradeHandler({
    isAuthorized: () => true,
    resolveTimeoutMs: 200,
    handshakeTimeoutMs: 200,
    ...options,
  });
  const server = createServer((_req, res) => res.writeHead(404).end());
  server.on("upgrade", handler);
  return listen(server);
}

function openUpgrade(port: number): { closed: Promise<number>; upgraded: Promise<{ socket: Socket; response: IncomingMessage }> } {
  const startedAt = Date.now();
  const req = request({
    host: "127.0.0.1",
    port,
    path: "/ws",
    headers: { Connection: "Upgrade", Upgrade: "websocket", Host: "box.example.test" },
  });
  const upgraded = new Promise<{ socket: Socket; response: IncomingMessage }>((resolve) => {
    req.on("upgrade", (response, socket) => resolve({ socket, response }));
  });
  const closed = new Promise<number>((resolve) => {
    req.on("error", () => resolve(Date.now() - startedAt));
    req.on("close", () => resolve(Date.now() - startedAt));
  });
  req.end();
  return { closed, upgraded };
}

describe("WS upgrade handler", () => {
  it("destroys the client socket when target resolution never settles", async () => {
    mock.method(console, "error", () => {});
    const port = await startFrontServer({ resolveTarget: () => new Promise(() => {}) });

    const elapsed = await openUpgrade(port).closed;

    assert.ok(elapsed >= 190, `closed after ${elapsed}ms, before the resolve timeout`);
    assert.ok(elapsed < 2000, `closed after ${elapsed}ms`);
  });

  it("destroys the client socket when the container accepts but never answers the handshake", async () => {
    mock.method(console, "error", () => {});
    const silent = createTcpServer((connection) => connection.resume());
    const targetPort = await listen(silent);
    const port = await startFrontServer({ resolveTarget: async () => `http://127.0.0.1:${targetPort}` });

    const elapsed = await openUpgrade(port).closed;

    assert.ok(elapsed >= 190, `closed after ${elapsed}ms, before the handshake timeout`);
    assert.ok(elapsed < 2000, `closed after ${elapsed}ms`);
  });

  it("destroys the client socket at once when there is no target", async () => {
    const port = await startFrontServer({ resolveTarget: async () => null });

    const elapsed = await openUpgrade(port).closed;

    assert.ok(elapsed < 150, `closed after ${elapsed}ms`);
  });

  it("keeps a proxied connection open past the handshake timeout", async () => {
    const upstream = createServer();
    upstream.on("upgrade", (_req, socket: Socket) => {
      socket.write("HTTP/1.1 101 Switching Protocols\r\nConnection: Upgrade\r\nUpgrade: websocket\r\n\r\n");
      socket.on("data", (chunk) => socket.write(chunk));
      socket.on("end", () => socket.end());
    });
    const targetPort = await listen(upstream);
    const port = await startFrontServer({ resolveTarget: async () => `http://127.0.0.1:${targetPort}` });

    const { socket, response } = await openUpgrade(port).upgraded;
    assert.equal(response.statusCode, 101);
    await new Promise((resolve) => setTimeout(resolve, 500));

    socket.write("ping");
    const [echo] = await once(socket, "data");
    assert.equal(echo.toString(), "ping");
    socket.destroy();
  });
});

describe("target resolver", () => {
  it("caches a found target and does not cache a miss", async () => {
    const results: (string | null)[] = [null, "http://a:8080", "http://b:8080"];
    const lookups: string[] = [];
    const resolve = createTargetResolver(async (host) => {
      lookups.push(host);
      return results.shift() ?? null;
    }, 60000);

    assert.equal(await resolve("Box.example.test:443"), null);
    assert.equal(await resolve("box.example.test"), "http://a:8080");
    assert.equal(await resolve("box.example.test"), "http://a:8080");
    assert.deepEqual(lookups, ["box.example.test", "box.example.test"]);
  });

  it("looks a target up again once its cache entry expires", async () => {
    let now = 1000;
    mock.method(Date, "now", () => now);
    let lookups = 0;
    const resolve = createTargetResolver(async () => `http://t${++lookups}:8080`, 5000);

    assert.equal(await resolve("box.example.test"), "http://t1:8080");
    now += 4999;
    assert.equal(await resolve("box.example.test"), "http://t1:8080");
    now += 2;
    assert.equal(await resolve("box.example.test"), "http://t2:8080");
  });

  it("resolves a missing host to no target without a lookup", async () => {
    const resolve = createTargetResolver(async () => assert.fail("looked up a missing host"), 5000);
    assert.equal(await resolve(undefined), null);
  });
});
