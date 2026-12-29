import { afterEach, beforeEach, describe, it } from "node:test";
import assert from "node:assert/strict";
import { once } from "node:events";
import { request, type IncomingMessage } from "node:http";
import { Duplex, PassThrough } from "node:stream";
import { io, type ManagerOptions, type Socket, type SocketOptions } from "socket.io-client";
import type { ClientToServerEvents, ServerToClientEvents, TerminalSize } from "./helpers/protocol.js";
import { startUiStub, type StreamSources, type UiStub } from "./helpers/ui-stub.js";

const MAX_UNACKNOWLEDGED_CHUNKS = 32;
const ACCESS_TOKEN = "s3cret";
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

let stub: UiStub | null = null;
let url: string;
let clients: Client[];
let terminals: FakeTerminal[];
let logs: PassThrough[];

const defaults: StreamSources = {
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
};

async function start({ accessToken, ...streams }: Partial<StreamSources> & { accessToken?: string } = {}): Promise<UiStub> {
  stub = await startUiStub({ accessToken, streams: { ...defaults, ...streams } });
  url = stub.origin;
  return stub;
}

const transitions = () => stub!.connections.map(({ event, transport }) => [event, transport]);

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
  clients = [];
  terminals = [];
  logs = [];
});

afterEach(async () => {
  for (const socket of clients) socket.disconnect();
  await stub?.stop();
  stub = null;
});

describe("handshake", () => {
  it("is refused without credentials on both transports, and recorded", async () => {
    await start({ accessToken: ACCESS_TOKEN });
    for (const transport of ["websocket", "polling"] as const) {
      const [error] = (await once(client({ transports: [transport] }) as never, "connect_error")) as [Error & { description?: unknown }];
      if (transport === "polling") assert.equal(error.description, 403);
    }
    await until(() => stub!.connections.length === 2, "the refusals");
    assert.deepEqual(transitions(), [["refused", "websocket"], ["refused", "polling"]]);
  });

  it("is accepted with credentials", async () => {
    await start({ accessToken: ACCESS_TOKEN });
    await connected({ extraHeaders: { authorization: `Bearer ${ACCESS_TOKEN}` } });
  });

  it("is accepted with the cookie the access token was exchanged for", async () => {
    await start({ accessToken: ACCESS_TOKEN });
    assert.equal((await fetch(`${url}/api/connections`)).status, 401);
    const exchange = await fetch(`${url}/api/connections?access_token=${ACCESS_TOKEN}&page=1`, { redirect: "manual" });
    assert.equal(exchange.status, 302);
    assert.equal(exchange.headers.get("location"), "/api/connections?page=1");
    const setCookie = exchange.headers.get("set-cookie")!;
    assert.doesNotMatch(setCookie, /domain/i);
    assert.match(setCookie, /HttpOnly/);
    const cookie = setCookie.split(";")[0];

    await connected({ extraHeaders: { cookie } });
    const records = (await (await fetch(`${url}/api/connections`, { headers: { cookie } })).json()) as unknown[];
    assert.deepEqual(records, stub!.connections);
  });

  it("is refused with wrong credentials", async () => {
    await start({ accessToken: ACCESS_TOKEN });
    for (const [name, value] of [["authorization", "Bearer wrong"], ["cookie", "crc_access=wrong"]]) {
      await once(client({ extraHeaders: { [name]: value } }) as never, "connect_error");
    }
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
    await until(() => stub!.connections.length === 1, "the refusal");
    assert.deepEqual(transitions(), [["refused", "polling"]]);
  });

  it("cannot use an existing session", async () => {
    await start();
    const handshake = await (await fetch(`${url}${polling}`)).text();
    const session = `${polling}&sid=${JSON.parse(handshake.slice(1)).sid}`;
    const post = (origin: string) => status(session, { method: "POST", headers: { origin }, body: "40" });

    assert.equal(await post("https://evil.example"), 403);
    assert.equal(await post("null"), 403);
    assert.equal(await status(`${session}&j=0`), 403);
    assert.deepEqual(stub!.connections.filter(({ event }) => event === "connect"), []);

    const upgrade = client({ query: { sid: JSON.parse(handshake.slice(1)).sid }, extraHeaders: { origin: "https://evil.example" } });
    await once(upgrade as never, "connect_error");

    assert.equal(await post(url), 200);
    await until(() => stub!.connections.some(({ event }) => event === "connect"), "the same-origin session");
  });
});

describe("app events", () => {
  it("reach every connected client", async () => {
    await start();
    const sockets = await Promise.all([connected(), connected()]);
    const received = sockets.map((socket) => once(socket as never, "container-removed"));
    stub!.sendEvent("container-removed", { id: "gone" });
    for (const [payload] of await Promise.all(received)) assert.deepEqual(payload, { id: "gone" });
  });

  it("missed during a short disconnect are not replayed, and the client is told it was not recovered", async () => {
    await start();
    const socket = await connected({ reconnection: true, reconnectionDelay: 200, randomizationFactor: 0 });
    const received: string[] = [];
    socket.on("container-removed", ({ id }) => received.push(id));
    stub!.sendEvent("container-removed", { id: "before" });
    await until(() => received.length === 1, "the first event");

    const reconnected = once(socket as never, "connect");
    socket.io.engine.close();
    await until(() => stub!.connections.some(({ event }) => event === "disconnect"), "the disconnect");
    stub!.sendEvent("container-removed", { id: "during" });
    await reconnected;
    stub!.sendEvent("container-removed", { id: "after" });
    await until(() => received.length === 2, "the event after the reconnect");

    assert.deepEqual(received, ["before", "after"]);
    assert.ok(!socket.recovered);
    assert.deepEqual(stub!.connections.map(({ event, recovered }) => [event, recovered]), [["connect", false], ["disconnect", false], ["connect", false]]);
  });

  it("reach a client in a burst larger than the default send buffer", async () => {
    await start();
    const socket = await connected();
    const received: string[] = [];
    socket.on("container-removed", ({ id }) => received.push(id));
    const sent = Array.from({ length: 2000 }, (_, index) => String(index));
    for (const id of sent) stub!.sendEvent("container-removed", { id });
    await until(() => received.length === sent.length, "every event");
    assert.deepEqual(received, sent);
  });
});

describe("the connection log", () => {
  const disconnectReason = async (): Promise<string | null> => {
    await until(() => stub!.connections.some(({ event }) => event === "disconnect"), "the disconnect");
    return stub!.connections.find(({ event }) => event === "disconnect")!.reason;
  };

  it("names the socket, transport and user agent", async () => {
    await start();
    const socket = await connected({ extraHeaders: { "user-agent": "test agent" } });
    const polling = await connected({ transports: ["polling"], extraHeaders: { "user-agent": "polling agent" } });
    await until(() => stub!.connections.length === 2, "the connections");
    assert.deepEqual(
      stub!.connections.map(({ at, ...record }) => record),
      [
        { event: "connect", socketId: socket.id, transport: "websocket", recovered: false, reason: null, userAgent: "test agent" },
        { event: "connect", socketId: polling.id, transport: "polling", recovered: false, reason: null, userAgent: "polling agent" },
      ],
    );
  });

  it("follows an upgrade from polling", async () => {
    await start();
    const socket = await connected({ transports: ["polling", "websocket"] });
    await until(() => socket.io.engine.transport.name === "websocket", "the upgrade");
    assert.equal(await openTerminal(socket, 1), null);
    socket.disconnect();
    await until(() => stub!.connections.length === 2, "the disconnect");
    assert.deepEqual(transitions(), [["connect", "polling"], ["disconnect", "websocket"]]);
  });

  for (const [how, reason, end] of [
    ["the client disconnects", "client namespace disconnect", (socket) => void socket.disconnect()],
    ["the client closes its transport", "transport close", (socket) => void socket.io.engine.close()],
    ["the network drops", "transport close", () => stub!.setReachable(false)],
    ["the client sends an unknown event", "server namespace disconnect", (socket) => void (socket as Socket).emit("unknown")],
    ["the server restarts", "server shutting down", () => void stub!.restart()],
  ] as Array<[string, string, (socket: Client) => void]>) {
    it(`gives "${reason}" as the reason when ${how}`, async () => {
      await start();
      end(await connected());
      assert.equal(await disconnectReason(), reason);
    });
  }

  it("records requests for a session the server does not know", async () => {
    await start();
    const response = await fetch(`${url}/socket.io/?EIO=4&transport=polling&sid=AAAAAAAAAAAAAAHs`);
    assert.equal(response.status, 400);
    assert.equal((await response.json() as { message: string }).message, "Session ID unknown");
    await until(() => stub!.connections.length === 1, "the refusal");
    assert.equal(stub!.connections[0].reason, "Session ID unknown");
  });
});

describe("a restarting server", () => {
  it("is reconnected to by its clients", async () => {
    await start();
    const socket = await connected({ reconnection: true, reconnectionDelay: 50, randomizationFactor: 0 });
    const lost = once(socket as never, "disconnect");
    const reconnected = once(socket as never, "connect");
    await stub!.restart();
    assert.equal((await lost)[0], "transport close");
    await reconnected;
  });

  it("does not tell a client whose handshake it interrupts to give up", async () => {
    let release = (): void => {};
    const releasing = new Promise<void>((resolve) => (release = resolve));
    await start({
      attachTerminal: async (containerId, size) => ({
        ...(await defaults.attachTerminal(containerId, size)),
        dispose: () => releasing,
      }),
    });
    await openTerminal(await connected(), 1);
    const messages: string[] = [];
    const joining = new WebSocket(`${url.replace("http", "ws")}/socket.io/?EIO=4&transport=websocket`);
    joining.addEventListener("message", ({ data }) => messages.push(data as string));
    await until(() => messages.some((message) => message.startsWith("0{")), "the handshake");

    const restarted = stub!.restart();
    await until(() => stub!.connections.some(({ reason }) => reason === "server shutting down"), "the shutdown");
    joining.send("40");
    await until(() => messages.some((message) => message.startsWith("4")), "an answer");
    release();
    await restarted;

    assert.deepEqual(messages.filter((message) => message.startsWith("44")), []);
    assert.equal(stub!.connections.filter(({ event }) => event === "connect").length, 1);
  });
});

describe("terminals", () => {
  for (const transport of ["websocket", "polling"] as const) {
    it(`carry input, output and sizes to the container's terminal over ${transport}`, async () => {
      await start();
      const socket = await connected({ transports: [transport] });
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
  }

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
    let released = false;
    await start({
      attachTerminal: async (containerId, size) => ({
        ...(await defaults.attachTerminal(containerId, size)),
        dispose: async () => {
          await new Promise((resolve) => setTimeout(resolve, 200));
          released = true;
        },
      }),
    });
    await openTerminal(await connected(), 1);
    await stub!.restart();
    assert.equal(released, true);
  });

  it("report why they ended, and are released", async () => {
    await start();
    const socket = await connected();
    await openTerminal(socket, 1);
    const closed = once(socket as never, "terminal-closed");
    terminals[0].push(null);
    assert.deepEqual((await closed).slice(0, 2), [1, "tmux exited"]);
    await until(() => terminals[0].disposed, "the terminal to be released");
  });

  it("report a container that cannot be opened through the acknowledgement", async () => {
    await start({ attachTerminal: async () => { throw new Error("Container is not managed by CRC"); } });
    const socket = await connected();
    assert.equal(await openTerminal(socket, 1), "Failed to open the terminal");
    assert.equal(socket.connected, true);
  });

  it("are not replayed to a reconnected client", async () => {
    await start();
    const socket = await connected({ reconnection: true, reconnectionDelay: 50, randomizationFactor: 0 });
    const output = collectOutput(socket);
    await openTerminal(socket, 1);
    terminals[0].push(Buffer.from("live"));
    await until(() => output.length === 1, "output");
    const reconnected = once(socket as never, "connect");
    socket.io.engine.close();
    await reconnected;
    await until(() => terminals[0].disposed, "the terminal to be released");
    assert.deepEqual(output, [[1, "live"]]);
  });

  it("are released when closed while still opening, without an acknowledgement", async () => {
    let finishOpening = (): void => {};
    const opening = new Promise<void>((resolve) => (finishOpening = resolve));
    await start({
      attachTerminal: async (containerId, size) => {
        const attachment = await defaults.attachTerminal(containerId, size);
        await opening;
        return attachment;
      },
    });
    const socket = await connected();
    let acknowledged = false;
    socket.emit("terminal-open", 1, CONTAINER_ID, SIZE, () => (acknowledged = true));
    socket.emit("terminal-close", 1);
    await until(() => terminals.length === 1, "the terminal to start opening");
    assert.equal(await openTerminal(socket, 2, "../etc"), "Failed to open the terminal");
    finishOpening();
    await until(() => terminals[0].disposed, "the terminal to be released");
    assert.equal(acknowledged, false);
  });

  it("refuse a stream id that is already open, keeping the first", async () => {
    await start();
    const socket = await connected();
    const output = collectOutput(socket);
    await openTerminal(socket, 1);
    assert.equal(await openTerminal(socket, 1), "Failed to open the terminal");
    terminals[0].push(Buffer.from("still here"));
    await until(() => output.length === 1, "output");
    assert.equal(terminals.length, 1);
  });

  it("wait for a client that has not acknowledged, then deliver the rest in order", async () => {
    await start();
    const socket = await connected();
    const received: string[] = [];
    const acknowledgements: Array<() => void> = [];
    socket.on("terminal-output", (_streamId, data, acknowledge) => {
      received.push(Buffer.from(data as Uint8Array).toString());
      acknowledgements.push(acknowledge);
    });
    await openTerminal(socket, 1);
    const chunks = Array.from({ length: 100 }, (_, index) => `chunk ${index}`);
    for (const chunk of chunks) {
      terminals[0].push(Buffer.from(chunk));
      await new Promise(setImmediate);
    }
    await until(() => received.length >= MAX_UNACKNOWLEDGED_CHUNKS, "the first chunks");
    await new Promise((resolve) => setTimeout(resolve, 100));
    assert.equal(received.length, MAX_UNACKNOWLEDGED_CHUNKS);
    while (received.length < chunks.length) {
      for (const acknowledge of acknowledgements.splice(0)) acknowledge();
      await new Promise((resolve) => setTimeout(resolve, 5));
    }
    assert.deepEqual(received, chunks);
  });
});

describe("logs", () => {
  it("report a container that cannot be opened through the acknowledgement", async () => {
    await start({ openLogLines: async () => { throw new Error("no such container"); } });
    const socket = await connected();
    const error = await new Promise((resolve) => socket.emit("logs-open", 1, CONTAINER_ID, resolve));
    assert.equal(error, "Failed to connect to log stream");
  });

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
