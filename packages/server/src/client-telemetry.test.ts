import { after, before, beforeEach, describe, it } from "node:test";
import assert from "node:assert/strict";
import type { Server } from "node:http";
import express from "express";
import { mkdtempSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { createClientTelemetryRouter } from "./client-telemetry.js";
import { CLIENT_TELEMETRY_RETAINED, ClientTelemetryStore } from "./client-telemetry-store.js";

describe("client telemetry routes", () => {
  let server: Server;
  let origin: string;
  let stateDir: string;
  let lines: string[] = [];

  before(async () => {
    stateDir = mkdtempSync(join(tmpdir(), "crc-client-telemetry-"));
    const app = express();
    app.use(express.json({ limit: "1mb" }));
    app.use(createClientTelemetryRouter({ store: new ClientTelemetryStore(stateDir), now: () => 2_000, log: (line) => lines.push(line) }));
    await new Promise<void>((resolve) => {
      server = app.listen(0, "127.0.0.1", () => resolve());
    });
    const address = server.address();
    if (address === null || typeof address === "string") throw new Error("no port");
    origin = `http://127.0.0.1:${address.port}`;
  });

  after(async () => {
    await new Promise<void>((resolve) => server.close(() => resolve()));
    rmSync(stateDir, { recursive: true, force: true });
  });

  beforeEach(() => {
    lines = [];
  });

  function post(body: unknown): Promise<Response> {
    return fetch(`${origin}/api/client-telemetry`, {
      method: "POST",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify(body),
    });
  }

  function batch(sessionId: string, types: string[], dropped = 0) {
    return {
      sessionId,
      userAgent: "Safari",
      dropped,
      entries: types.map((type, seq) => ({ seq, at: 1_500, type, detail: { source: 1, readyState: 0 } })),
    };
  }

  it("logs each entry with its delivery lag and serves it back by session", async () => {
    const res = await post(batch("logged", ["event-stream-error"], 3));
    assert.equal(res.status, 204);

    assert.deepEqual(
      lines.map((line) => JSON.parse(line.replace("[client-telemetry] ", ""))),
      [
        { sessionId: "logged", userAgent: "Safari" },
        { sessionId: "logged", dropped: 3 },
        { sessionId: "logged", seq: 0, at: 1_500, type: "event-stream-error", detail: { source: 1, readyState: 0 }, lagMs: 500 },
      ],
    );

    const served = await (await fetch(`${origin}/api/client-telemetry?session=logged`)).json();
    assert.deepEqual(served, [
      {
        receivedAt: 2_000,
        sessionId: "logged",
        userAgent: "Safari",
        seq: 0,
        at: 1_500,
        type: "event-stream-error",
        detail: { source: 1, readyState: 0 },
      },
    ]);
  });

  it("stores and logs a resent entry only once, whatever order the batches arrive in", async () => {
    const [first, second, third] = batch("resent", ["a", "b", "c"]).entries;
    const send = (entries: unknown[]) => post({ ...batch("resent", []), entries });
    await send([third]);
    await send([first, second]);
    await send([first, second, third, third]);

    const served = (await (await fetch(`${origin}/api/client-telemetry?session=resent`)).json()) as { type: string }[];
    assert.deepEqual(served.map((record) => record.type), ["c", "a", "b"]);
    assert.equal(lines.filter((line) => line.includes('"type"')).length, 3);
  });

  it("rejects malformed batches", async () => {
    for (const body of [
      { ...batch("bad", []), sessionId: "" },
      { ...batch("bad", []), entries: "nope" },
      { ...batch("bad", []), entries: [{ seq: 0, at: 0, type: "x", detail: { nested: { no: true } } }] },
    ]) {
      assert.equal((await post(body)).status, 400);
    }
    assert.deepEqual(lines, []);
  });

  it(`retains only the latest ${CLIENT_TELEMETRY_RETAINED} entries`, async () => {
    const types = Array.from({ length: 1000 }, (_, i) => `t${i}`);
    for (let i = 0; i < CLIENT_TELEMETRY_RETAINED / 1000 + 1; i++) {
      assert.equal((await post(batch(`bulk-${i}`, types))).status, 204);
    }
    const served = (await (await fetch(`${origin}/api/client-telemetry`)).json()) as { sessionId: string }[];
    assert.equal(served.length, CLIENT_TELEMETRY_RETAINED);
    assert.equal(served.some((record) => record.sessionId === "bulk-0"), false);
  });
});
