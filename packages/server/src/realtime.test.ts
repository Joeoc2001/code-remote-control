import { afterEach, beforeEach, describe, it, mock } from "node:test";
import assert from "node:assert/strict";
import { once } from "node:events";
import { createServer, request, type IncomingMessage, type Server } from "node:http";
import type { AddressInfo } from "node:net";
import { Duplex, PassThrough } from "node:stream";
import { io, type ManagerOptions, type Socket, type SocketOptions } from "socket.io-client";
import { emitEvent } from "./app-events.js";
import { ConnectionLog } from "./connection-log.js";
import { createRealtime, type Realtime, type RealtimeDeps } from "./realtime.js";
import type { ClientToServerEvents, ServerToClientEvents, TerminalSize } from "./types.js";

const CONTAINER_ID = "a".repeat(64);
const SIZE = { cols: 80, rows: 24 };

type Client = Socket<ServerToClientEvents, ClientToServerEvents>;

class FakeTerminal extends Duplex {
  readonly input: string[] = [];
  readonly sizes: TerminalSize[] = [];
  disposed = false;

  override _read(): void {}

  override _write(chunk: Buffer, _encoding: BufferEncoding, done: () => void): void {
    this.input.push(chunk.toString());
    done();
  }
}

let server: Server;
let realtime: Realtime;
let url: string;
let clients: Client[];
let terminals: FakeTerminal[];
let logs: PassThrough[];
let connections: ConnectionLog;

const defaults = (): RealtimeDeps => ({
  isAuthorized: () => true,
  attachTerminal: async (_containerId, size) => {
    const terminal = new FakeTerminal();
    terminal.sizes.push(size);
    terminals.push(terminal);
    return {
      stream: terminal,
      resize: async (next) => void terminal.sizes.push(next),
      exitReason: async () => "tmux exited",
      dispose: async () => {
        terminal.disposed = true;
        terminal.destroy();
      },
    };
  },
  openLogLines: async () => {
    const stream = new PassThrough({ objectMode: true });
    logs.push(stream);
    return stream;
  },
  connections,
});

async function start(overrides: Partial<RealtimeDeps> = {}): Promise<void> {
  server = createServer((_req, res) => res.writeHead(404).end());
  realtime = createRealtime(server, { ...defaults(), ...overrides });
  server.listen(0, "127.0.0.1");
  await once(server, "listening");
  url = `http://127.0.0.1:${(server.address() as AddressInfo).port}`;
}

function client(options: Partial<ManagerOptions & SocketOptions> = {}): Client {
  const socket: Client = io(url, { transports: ["websocket"], forceNew: true, reconnection: false, ...options });
  clients.push(socket);
  return socket;
}

async function connected(options?: Partial<ManagerOptions & SocketOptions>): Promise<Client> {
  const socket = client(options);
  await once(socket as never, "connect");
  return socket;
}

async function until(condition: () => boolean, what: string): Promise<void> {
  const deadline = Date.now() + 5000;
  while (!condition()) {
    assert.ok(Date.now() < deadline, `timed out waiting for ${what}`);
    await new Promise((resolve) => setTimeout(resolve, 5));
  }
}

function openTerminal(socket: Client, streamId: number, containerId = CONTAINER_ID): Promise<string | null> {
  return new Promise((resolve) => socket.emit("terminal-open", streamId, containerId, SIZE, resolve));
}

function collectOutput(socket: Client): Array<[number, string]> {
  const output: Array<[number, string]> = [];
  socket.on("terminal-output", (streamId, data, received) => {
    output.push([streamId, Buffer.from(data as Uint8Array).toString()]);
    received();
  });
  return output;
}

beforeEach(() => {
  mock.method(console, "log", () => {});
  mock.method(console, "error", () => {});
  clients = [];
  terminals = [];
  logs = [];
  connections = new ConnectionLog();
});

afterEach(async () => {
  for (const socket of clients) socket.disconnect();
  await realtime.close();
  mock.restoreAll();
});

describe("handshake", () => {
  const isAuthorized = (req: IncomingMessage) => req.headers.authorization === "Bearer secret";

  it("is refused without credentials on both transports, and recorded", async () => {
    await start({ isAuthorized });
    for (const transport of ["websocket", "polling"] as const) {
      const [error] = (await once(client({ transports: [transport] }) as never, "connect_error")) as [Error & { description?: unknown }];
      if (transport === "polling") assert.equal(error.description, 403);
    }
    await until(() => connections.recent().length === 2, "the refusals");
    assert.deepEqual(connections.recent().map(({ event, transport }) => [event, transport]), [["refused", "websocket"], ["refused", "polling"]]);
  });

  it("is accepted with credentials", async () => {
    await start({ isAuthorized });
    await connected({ extraHeaders: { authorization: "Bearer secret" } });
  });

  it("is refused from another site's page", async () => {
    await start();
    await once(client({ extraHeaders: { origin: "https://evil.example" } }) as never, "connect_error");
    await connected({ extraHeaders: { origin: url } });
  });

  it("is refused when the Host header is malformed, leaving the server running", async () => {
    await start();
    const handshake = request(`${url}/socket.io/?EIO=4&transport=polling`, { headers: { host: "a b", origin: url } }).end();
    const [response] = (await once(handshake, "response")) as [IncomingMessage];
    response.resume();
    assert.equal(response.statusCode, 403);
    await connected({ extraHeaders: { origin: url } });
  });
});

describe("requests from another site's page", () => {
  const polling = "/socket.io/?EIO=4&transport=polling";
  const status = async (path: string, init?: RequestInit) => {
    const response = await fetch(`${url}${path}`, init);
    await response.text();
    return response.status;
  };

  it("cannot open a session through JSONP, which carries no Origin", async () => {
    await start();
    assert.equal(await status(`${polling}&j=0`, { headers: { "sec-fetch-site": "cross-site" } }), 403);
    await until(() => connections.recent().length === 1, "the refusal");
    assert.deepEqual(connections.recent().map(({ event, transport }) => [event, transport]), [["refused", "polling"]]);
  });

  it("cannot use an existing session", async () => {
    await start();
    const handshake = await (await fetch(`${url}${polling}`)).text();
    const session = `${polling}&sid=${JSON.parse(handshake.slice(1)).sid}`;
    const post = (origin: string) => status(session, { method: "POST", headers: { origin }, body: "40" });

    assert.equal(await post("https://evil.example"), 403);
    assert.equal(await post("null"), 403);
    assert.equal(await status(`${session}&j=0`), 403);
    assert.deepEqual(connections.recent().filter(({ event }) => event === "connect"), []);

    const upgrade = client({ query: { sid: JSON.parse(handshake.slice(1)).sid }, extraHeaders: { origin: "https://evil.example" } });
    await once(upgrade as never, "connect_error");

    assert.equal(await post(url), 200);
    await until(() => connections.recent().some(({ event }) => event === "connect"), "the same-origin session");
  });
});

describe("app events", () => {
  it("reach every connected client", async () => {
    await start();
    const sockets = await Promise.all([connected(), connected()]);
    const received = sockets.map((socket) => once(socket as never, "container-removed"));
    emitEvent("container-removed", { id: "gone" });
    for (const [payload] of await Promise.all(received)) assert.deepEqual(payload, { id: "gone" });
  });

  it("missed during a short disconnect are replayed to a recovered client", async () => {
    await start();
    const socket = await connected({ reconnection: true, reconnectionDelay: 200, randomizationFactor: 0 });
    const received: string[] = [];
    socket.on("container-removed", ({ id }) => received.push(id));
    emitEvent("container-removed", { id: "before" });
    await until(() => received.length === 1, "the first event");

    socket.io.engine.close();
    await until(() => connections.recent().some(({ event }) => event === "disconnect"), "the disconnect");
    emitEvent("container-removed", { id: "during" });
    await until(() => received.length === 2, "the replayed event");

    assert.deepEqual(received, ["before", "during"]);
    assert.equal(socket.recovered, true);
    assert.deepEqual(connections.recent().map(({ event, recovered }) => [event, recovered]), [["connect", false], ["disconnect", false], ["connect", true]]);
  });
});

describe("terminals", () => {
  it("carry input, output and sizes to the container's terminal", async () => {
    await start();
    const socket = await connected();
    const output = collectOutput(socket);
    assert.equal(await openTerminal(socket, 1), null);

    terminals[0].push(Buffer.from("prompt ✻"));
    await until(() => output.length === 1, "output");
    assert.deepEqual(output, [[1, "prompt ✻"]]);

    socket.emit("terminal-input", 1, "ls\r");
    socket.emit("terminal-resize", 1, { cols: 100, rows: 40 });
    await until(() => terminals[0].sizes.length === 2, "the resize");
    assert.deepEqual(terminals[0].input, ["ls\r"]);
    assert.deepEqual(terminals[0].sizes, [SIZE, { cols: 100, rows: 40 }]);
  });

  it("only send output to the socket that opened them", async () => {
    await start();
    const [owner, other] = await Promise.all([connected(), connected()]);
    const [ownerOutput, otherOutput] = [collectOutput(owner), collectOutput(other)];
    await openTerminal(owner, 1);
    await openTerminal(other, 1);
    terminals[0].push(Buffer.from("private"));
    terminals[1].push(Buffer.from("elsewhere"));
    await until(() => ownerOutput.length + otherOutput.length === 2, "output");
    assert.deepEqual([ownerOutput, otherOutput], [[[1, "private"]], [[1, "elsewhere"]]]);
  });

  for (const [how, end] of [
    ["closed", (socket: Client) => void socket.emit("terminal-close", 1)],
    ["disconnected", (socket: Client) => void socket.disconnect()],
  ] as const) {
    it(`are released when ${how}`, async () => {
      await start();
      const socket = await connected();
      await openTerminal(socket, 1);
      end(socket);
      await until(() => terminals[0].disposed, "the terminal to be released");
    });
  }

  it("are released before the server finishes closing", async () => {
    await start();
    await openTerminal(await connected(), 1);
    await realtime.close();
    assert.equal(terminals[0].disposed, true);
  });

  it("report why they ended, and are released", async () => {
    await start();
    const socket = await connected();
    await openTerminal(socket, 1);
    const closed = once(socket as never, "terminal-closed");
    terminals[0].push(null);
    assert.deepEqual((await closed).slice(0, 2), [1, "tmux exited"]);
    assert.equal(terminals[0].disposed, true);
  });

  it("report a container that cannot be opened through the acknowledgement", async () => {
    await start({ attachTerminal: async () => { throw new Error("Container is not managed by CRC"); } });
    const socket = await connected();
    assert.equal(await openTerminal(socket, 1), "Failed to open the terminal");
    assert.equal(socket.connected, true);
  });

  it("are not replayed to a recovered client", async () => {
    await start();
    const socket = await connected({ reconnection: true, reconnectionDelay: 50, randomizationFactor: 0 });
    const output: string[] = [];
    socket.on("terminal-output", (_streamId, data) => output.push(Buffer.from(data as Uint8Array).toString()));
    const event = once(socket as never, "container-removed");
    emitEvent("container-removed", { id: "offset" });
    await event;
    await openTerminal(socket, 1);
    terminals[0].push(Buffer.from("live"));
    await until(() => output.length === 1, "output");
    socket.io.engine.close();
    await once(socket as never, "connect");
    assert.equal(socket.recovered, true);
    assert.deepEqual(output, ["live"]);
    assert.equal(terminals[0].disposed, true);
  });
});

describe("logs", () => {
  it("deliver lines, then say the log ended", async () => {
    await start();
    const socket = await connected();
    const received: string[] = [];
    socket.on("log-lines", (streamId, lines, acknowledge) => {
      assert.equal(streamId, 7);
      received.push(...lines);
      acknowledge();
    });
    const ended = once(socket as never, "log-ended");
    assert.equal(await new Promise((resolve) => socket.emit("logs-open", 7, CONTAINER_ID, resolve)), null);
    logs[0].write(["one", "two"]);
    logs[0].end(["three"]);
    assert.equal((await ended)[0], 7);
    assert.deepEqual(received, ["one", "two", "three"]);
  });

  for (const [how, end] of [
    ["closed", (socket: Client) => void socket.emit("logs-close", 7)],
    ["disconnected", (socket: Client) => void socket.disconnect()],
  ] as const) {
    it(`release the container's stream when ${how}`, async () => {
      await start();
      const socket = await connected();
      await new Promise((resolve) => socket.emit("logs-open", 7, CONTAINER_ID, resolve));
      end(socket);
      await until(() => logs[0].destroyed, "the log stream to be destroyed");
    });
  }
});

describe("an invalid container id", () => {
  it("is refused through the acknowledgement without dropping the connection", async () => {
    await start();
    const socket = await connected();
    assert.equal(await openTerminal(socket, 1, "../etc"), "Failed to open the terminal");
    assert.equal(await new Promise((resolve) => socket.emit("logs-open", 2, "../etc", resolve)), "Failed to connect to log stream");
    assert.deepEqual([terminals.length, logs.length, socket.connected], [0, 0, true]);
  });
});

describe("malformed messages", () => {
  for (const [name, args] of [
    ["terminal-open", [1, CONTAINER_ID, { cols: 0, rows: 24 }, () => {}]],
    ["terminal-open", [1, CONTAINER_ID, SIZE]],
    ["terminal-input", [1, { data: "x" }]],
    ["toString", []],
  ] as Array<[string, unknown[]]>) {
    it(`disconnect the sender of ${name} ${JSON.stringify(args)} without harming the server`, async () => {
      await start();
      const socket = await connected();
      const disconnected = once(socket as never, "disconnect");
      (socket as Socket).emit(name, ...args);
      await disconnected;
      assert.equal(terminals.length, 0);
      await connected();
    });
  }
});
