import { after, before, describe, it } from "node:test";
import assert from "node:assert/strict";
import { once } from "node:events";
import { createServer, type Server } from "node:http";
import type { AddressInfo } from "node:net";
import express from "express";
import { io } from "socket.io-client";
import { ConnectionLog, createConnectionsRouter } from "./connection-log.js";
import { createRealtime, type Realtime } from "./realtime.js";

process.env.CRC_ACCESS_TOKEN = "s3cret";
const { authMiddleware, isRequestAuthorized } = await import("./auth.js");

describe("access token", () => {
  let server: Server;
  let realtime: Realtime;
  let origin: string;

  before(async () => {
    const connections = new ConnectionLog();
    const app = express();
    app.use(authMiddleware);
    app.use(createConnectionsRouter(connections));
    server = createServer(app);
    const unavailable = async (): Promise<never> => {
      throw new Error("not served");
    };
    realtime = createRealtime(server, { isAuthorized: isRequestAuthorized, attachTerminal: unavailable, openLogLines: unavailable, connections });
    server.listen(0, "127.0.0.1");
    await once(server, "listening");
    origin = `http://127.0.0.1:${(server.address() as AddressInfo).port}`;
  });

  after(() => realtime.close());

  async function handshake(extraHeaders: Record<string, string>): Promise<"connect" | "connect_error"> {
    const socket = io(origin, { transports: ["websocket"], forceNew: true, reconnection: false, extraHeaders });
    const outcome = await Promise.race([
      once(socket as never, "connect").then(() => "connect" as const),
      new Promise<"connect_error">((resolve) => socket.on("connect_error", () => resolve("connect_error"))),
    ]);
    socket.disconnect();
    return outcome;
  }

  it("exchanged for a host-only cookie opens both the API and the socket", async () => {
    assert.equal((await fetch(`${origin}/api/connections`)).status, 401);
    const response = await fetch(`${origin}/api/connections?access_token=s3cret&page=1`, { redirect: "manual" });
    assert.equal(response.status, 302);
    assert.equal(response.headers.get("location"), "/api/connections?page=1");
    const setCookie = response.headers.get("set-cookie")!;
    assert.doesNotMatch(setCookie, /domain/i);
    assert.match(setCookie, /HttpOnly/);
    const cookie = setCookie.split(";")[0];

    assert.equal(await handshake({ cookie }), "connect");
    const records = (await (await fetch(`${origin}/api/connections`, { headers: { cookie } })).json()) as Array<{ event: string }>;
    assert.equal(records[0].event, "connect");
  });

  it("is accepted by the socket as a bearer token and refused when wrong or missing", async () => {
    assert.equal(await handshake({ authorization: "Bearer s3cret" }), "connect");
    assert.equal(await handshake({ authorization: "Bearer wrong" }), "connect_error");
    assert.equal(await handshake({ cookie: "crc_access=wrong" }), "connect_error");
    assert.equal(await handshake({}), "connect_error");
  });
});
