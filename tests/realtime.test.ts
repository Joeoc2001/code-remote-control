import { afterEach, beforeEach, describe, it } from "node:test";
import assert from "node:assert/strict";
import { once } from "node:events";
import { request, type IncomingMessage } from "node:http";
import { Duplex, PassThrough } from "node:stream";
import type { ClientMessage, ServerMessage, TerminalSize } from "./helpers/protocol.js";
import { startUiStub, type StreamSources, type UiStub } from "./helpers/ui-stub.js";

const MAX_UNACKNOWLEDGED_CHUNKS = 32;
const ACCESS_TOKEN = "s3cret";
const CONTAINER_ID = "a".repeat(64);
const SIZE = { cols: 80, rows: 24 };
const UNAUTHORIZED = 4401;
const HELLO: ClientMessage = { type: "hello", pageId: "page", pageConnections: 1, lastEnd: null, hungHandshakes: 0, hiddenMs: 0 };

class Client {
  readonly socket: WebSocket;
  readonly received: ServerMessage[] = [];
  readonly closed: Promise<number>;
  closeCode: number | null = null;
  acknowledging = true;

  constructor(headers: Record<string, string> = {}) {
    this.socket = new WebSocket(`${url.replace("http", "ws")}/api/realtime`, { headers } as never);
    this.socket.addEventListener("message", ({ data }) => {
      const message = JSON.parse(data as string) as ServerMessage;
      this.received.push(message);
      if (this.acknowledging && (message.type === "terminal-output" || message.type === "log-lines")) {
        this.send({ type: "received", streamId: message.streamId });
      }
    });
    this.socket.addEventListener("error", () => {});
    this.closed = new Promise((resolve) =>
      this.socket.addEventListener("close", ({ code }) => {
        this.closeCode = code;
        resolve(code);
      }),
    );
    clients.push(this);
  }

  send(message: ClientMessage): void {
    this.socket.send(JSON.stringify(message));
  }

  of<Type extends ServerMessage["type"]>(type: Type): Array<Extract<ServerMessage, { type: Type }>> {
    return this.received.filter((message): message is Extract<ServerMessage, { type: Type }> => message.type === type);
  }

  output(): Array<[number, string]> {
    return this.of("terminal-output").map(({ streamId, data }) => [streamId, Buffer.from(data, "base64").toString()]);
  }

  removedContainers(): string[] {
    return this.of("app").map((message) => (message.payload as { id: string }).id);
  }

  async opened(message: Extract<ClientMessage, { type: "terminal-open" | "logs-open" }>): Promise<string | null> {
    const seen = this.received.length;
    this.send(message);
    const isAnswer = (answer: ServerMessage) =>
      ["terminal-opened", "logs-opened", "stream-failed"].includes(answer.type) && (answer as { streamId: number }).streamId === message.streamId;
    await until(() => this.received.slice(seen).some(isAnswer), "the stream to open or fail");
    const answer = this.received.slice(seen).find(isAnswer)!;
    return answer.type === "stream-failed" ? answer.reason : null;
  }
}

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

async function connected(headers?: Record<string, string>, hello: ClientMessage = HELLO): Promise<Client> {
  const client = new Client(headers);
  await once(client.socket, "open");
  client.send(hello);
  client.send({ type: "heartbeat" });
  await until(() => client.of("heartbeat").length === 1 || client.closeCode !== null, "the first answer");
  assert.equal(client.closeCode, null);
  return client;
}

async function until(condition: () => boolean, what: string): Promise<void> {
  const deadline = Date.now() + 5000;
  while (!condition()) {
    assert.ok(Date.now() < deadline, `timed out waiting for ${what}`);
    await new Promise((resolve) => setTimeout(resolve, 5));
  }
}

const openTerminal = (client: Client, streamId: number, containerId = CONTAINER_ID) =>
  client.opened({ type: "terminal-open", streamId, containerId, size: SIZE });
const openLogs = (client: Client, streamId: number, containerId = CONTAINER_ID) =>
  client.opened({ type: "logs-open", streamId, containerId });

const events = () => stub!.connections.map(({ event }) => event);

beforeEach(() => {
  clients = [];
  terminals = [];
  logs = [];
});

afterEach(async () => {
  for (const { socket } of clients) socket.close();
  await stub?.stop();
  stub = null;
});

describe("handshake", () => {
  it("is refused without or with wrong credentials, saying so, and recorded", async () => {
    await start({ accessToken: ACCESS_TOKEN });
    for (const headers of [{}, { authorization: "Bearer wrong" }, { cookie: "crc_access=wrong" }]) {
      const client = new Client(headers as Record<string, string>);
      await once(client.socket, "open");
      client.send(HELLO);
      client.send({ type: "terminal-open", streamId: 1, containerId: CONTAINER_ID, size: SIZE });
      assert.equal(await client.closed, UNAUTHORIZED);
      assert.deepEqual(client.received, []);
    }
    await until(() => stub!.connections.length === 3, "the refusals");
    assert.deepEqual(stub!.connections.map(({ event, reason }) => [event, reason]), Array(3).fill(["refused", "unauthorized"]));
    assert.equal(terminals.length, 0);
  });

  it("is accepted with credentials", async () => {
    await start({ accessToken: ACCESS_TOKEN });
    await connected({ authorization: `Bearer ${ACCESS_TOKEN}` });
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

    await connected({ cookie });
    const records = (await (await fetch(`${url}/api/connections`, { headers: { cookie } })).json()) as unknown[];
    assert.equal(records.length, 1);
    assert.deepEqual(records, stub!.connections);
  });

  it("is refused from another site's page before the upgrade", async () => {
    await start();
    for (const origin of ["https://evil.example", "null"]) {
      const client = new Client({ origin });
      await client.closed;
      assert.deepEqual(client.received, []);
    }
    await until(() => stub!.connections.length === 2, "the refusals");
    assert.deepEqual(events(), ["refused", "refused"]);
    await connected({ origin: url });
  });

  it("is refused when the Host header is malformed, leaving the server running", async () => {
    await start();
    const upgrade = {
      connection: "Upgrade",
      upgrade: "websocket",
      "sec-websocket-version": "13",
      "sec-websocket-key": "dGhlIHNhbXBsZSBub25jZQ==",
    };
    const handshake = request(`${url}/api/realtime`, { headers: { ...upgrade, host: "a b", origin: url } }).end();
    const [response] = (await once(handshake, "response")) as [IncomingMessage];
    response.resume();
    assert.equal(response.statusCode, 403);
    await connected({ origin: url });
  });

  it("is dropped when the first message is not a hello", async () => {
    await start();
    const client = new Client();
    await once(client.socket, "open");
    client.send({ type: "terminal-open", streamId: 1, containerId: CONTAINER_ID, size: SIZE });
    await client.closed;
    await until(() => stub!.connections.length === 1, "the refusal");
    assert.deepEqual([events(), terminals.length], [["refused"], 0]);
  });
});

describe("app events", () => {
  it("reach every connected client", async () => {
    await start();
    const both = await Promise.all([connected(), connected()]);
    stub!.sendEvent("container-removed", { id: "gone" });
    await until(() => both.every((client) => client.of("app").length === 1), "the event");
    for (const client of both) {
      assert.deepEqual(client.of("app"), [{ type: "app", event: "container-removed", payload: { id: "gone" } }]);
    }
  });

  it("missed while disconnected are not replayed", async () => {
    await start();
    const first = await connected();
    stub!.sendEvent("container-removed", { id: "before" });
    await until(() => first.of("app").length === 1, "the first event");
    first.socket.close();
    await until(() => events().includes("disconnect"), "the disconnect");
    stub!.sendEvent("container-removed", { id: "during" });

    const second = await connected();
    stub!.sendEvent("container-removed", { id: "after" });
    await until(() => second.of("app").length === 1, "the event after the reconnect");
    assert.deepEqual([first.removedContainers(), second.removedContainers()], [["before"], ["after"]]);
  });

  it("reach a client in a burst, in order", async () => {
    await start();
    const client = await connected();
    const sent = Array.from({ length: 2000 }, (_, index) => String(index));
    for (const id of sent) stub!.sendEvent("container-removed", { id });
    await until(() => client.of("app").length === sent.length, "every event");
    assert.deepEqual(client.removedContainers(), sent);
  });
});

describe("the connection log", () => {
  const disconnectReason = async (): Promise<string | null> => {
    await until(() => events().includes("disconnect"), "the disconnect");
    return stub!.connections.find(({ event }) => event === "disconnect")!.reason;
  };

  it("names the user agent, the page and how its last connection ended", async () => {
    await start();
    const page = { pageId: "p1", pageConnections: 3, lastEnd: "closed with 1006", hungHandshakes: 1, hiddenMs: 1500 };
    const client = await connected({ "user-agent": "test agent" }, { type: "hello", ...page });
    client.socket.close();
    await until(() => stub!.connections.length === 2, "the disconnect");
    const [connect, disconnect] = stub!.connections.map(({ at, socketId, ...record }) => record);
    assert.deepEqual(connect, { event: "connect", reason: null, userAgent: "test agent", ...page });
    assert.deepEqual(disconnect, { ...connect, event: "disconnect", reason: "closed by the client with 1005" });
    assert.ok(stub!.connections[0].socketId);
    assert.equal(stub!.connections[0].socketId, stub!.connections[1].socketId);
  });

  for (const [how, reason, end] of [
    ["the client closes the connection", /^closed by the client with 3000$/, (client) => client.socket.close(3000)],
    ["the network drops", /^connection lost: /, () => stub!.setReachable(false)],
    ["the client sends an unknown message", /^malformed message$/, (client) => client.send({ type: "unknown" } as never)],
    ["the server restarts", /^server shutting down$/, () => void stub!.restart()],
  ] as Array<[string, RegExp, (client: Client) => void]>) {
    it(`gives ${reason} as the reason when ${how}`, async () => {
      await start();
      end(await connected());
      assert.match((await disconnectReason())!, reason);
    });
  }
});

describe("a restarting server", () => {
  it("closes its clients' connections with a code that is not a refusal", async () => {
    await start();
    const client = await connected();
    await stub!.restart();
    assert.equal(await client.closed, 1012);
    await connected();
  });

  it("does not tell a client whose handshake it interrupts to give up", async () => {
    await start();
    const joining = new Client();
    await once(joining.socket, "open");
    await stub!.restart();
    assert.equal(await joining.closed, 1012);
    assert.deepEqual(events(), ["refused"]);
  });
});

describe("terminals", () => {
  it("carry input, output and sizes to the container's terminal", async () => {
    await start();
    const client = await connected();
    assert.equal(await openTerminal(client, 1), null);

    terminals[0].push(Buffer.from("prompt ✻"));
    await until(() => client.output().length === 1, "output");
    assert.deepEqual(client.output(), [[1, "prompt ✻"]]);

    client.send({ type: "terminal-input", streamId: 1, data: "ls\r" });
    client.send({ type: "terminal-resize", streamId: 1, size: { cols: 100, rows: 40 } });
    await until(() => terminals[0].sizes.length === 2 && terminals[0].input.length === 1, "the input and resize");
    assert.deepEqual(terminals[0].input, ["ls\r"]);
    assert.deepEqual(terminals[0].sizes, [SIZE, { cols: 100, rows: 40 }]);
  });

  it("carry output that splits a character between chunks", async () => {
    await start();
    const client = await connected();
    await openTerminal(client, 1);
    const bytes = Buffer.from("✻");
    terminals[0].push(bytes.subarray(0, 1));
    await until(() => client.of("terminal-output").length === 1, "the first byte");
    terminals[0].push(bytes.subarray(1));
    await until(() => client.of("terminal-output").length === 2, "the other bytes");
    const chunks = client.of("terminal-output").map(({ data }) => Buffer.from(data, "base64"));
    assert.equal(Buffer.concat(chunks).toString(), "✻");
  });

  it("only send output to the socket that opened them", async () => {
    await start();
    const [owner, other] = await Promise.all([connected(), connected()]);
    await openTerminal(owner, 1);
    await openTerminal(other, 1);
    terminals[0].push(Buffer.from("private"));
    terminals[1].push(Buffer.from("elsewhere"));
    await until(() => owner.output().length + other.output().length === 2, "output");
    assert.deepEqual([owner.output(), other.output()], [[[1, "private"]], [[1, "elsewhere"]]]);
  });

  for (const [how, end] of [
    ["closed", (socket: Client) => void socket.send({ type: "terminal-close", streamId: 1 })],
    ["disconnected", (socket: Client) => void socket.socket.close()],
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
    terminals[0].push(null);
    await until(() => socket.of("terminal-closed").length === 1, "the reason");
    assert.deepEqual(socket.of("terminal-closed"), [{ type: "terminal-closed", streamId: 1, reason: "tmux exited" }]);
    await until(() => terminals[0].disposed, "the terminal to be released");
  });

  it("report a container that cannot be opened", async () => {
    await start({ attachTerminal: async () => { throw new Error("Container is not managed by CRC"); } });
    const socket = await connected();
    assert.equal(await openTerminal(socket, 1), "Failed to open the terminal");
    assert.equal(socket.closeCode, null);
  });

  it("are released when closed while still opening, without saying they opened", async () => {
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
    socket.send({ type: "terminal-open", streamId: 1, containerId: CONTAINER_ID, size: SIZE });
    socket.send({ type: "terminal-close", streamId: 1 });
    await until(() => terminals.length === 1, "the terminal to start opening");
    assert.equal(await openTerminal(socket, 2, "../etc"), "Failed to open the terminal");
    finishOpening();
    await until(() => terminals[0].disposed, "the terminal to be released");
    assert.deepEqual(socket.of("terminal-opened"), []);
  });

  it("refuse a stream id that is already open, keeping the first", async () => {
    await start();
    const socket = await connected();
    await openTerminal(socket, 1);
    assert.equal(await openTerminal(socket, 1), "Failed to open the terminal");
    terminals[0].push(Buffer.from("still here"));
    await until(() => socket.output().length === 1, "output");
    assert.equal(terminals.length, 1);
  });

  it("wait for a client that has not acknowledged, then deliver the rest in order", async () => {
    await start();
    const socket = await connected();
    socket.acknowledging = false;
    let acknowledged = 0;
    const received = () => socket.output().map(([, text]) => text);
    await openTerminal(socket, 1);
    const chunks = Array.from({ length: 100 }, (_, index) => `chunk ${index}`);
    for (const chunk of chunks) {
      terminals[0].push(Buffer.from(chunk));
      await new Promise(setImmediate);
    }
    await until(() => received().length >= MAX_UNACKNOWLEDGED_CHUNKS, "the first chunks");
    await new Promise((resolve) => setTimeout(resolve, 100));
    assert.equal(received().length, MAX_UNACKNOWLEDGED_CHUNKS);
    while (received().length < chunks.length) {
      for (; acknowledged < received().length; acknowledged += 1) socket.send({ type: "received", streamId: 1 });
      await new Promise((resolve) => setTimeout(resolve, 5));
    }
    assert.deepEqual(received(), chunks);
  });
});

describe("logs", () => {
  it("report a container that cannot be opened", async () => {
    await start({ openLogLines: async () => { throw new Error("no such container"); } });
    const socket = await connected();
    assert.equal(await openLogs(socket, 1), "Failed to connect to log stream");
  });

  it("deliver lines, then say the log ended", async () => {
    await start();
    const socket = await connected();
    assert.equal(await openLogs(socket, 7), null);
    logs[0].write(["one", "two"]);
    logs[0].end(["three"]);
    await until(() => socket.of("log-ended").length === 1, "the end");
    assert.equal(socket.of("log-ended")[0].streamId, 7);
    assert.ok(socket.of("log-lines").every(({ streamId }) => streamId === 7));
    assert.deepEqual(socket.of("log-lines").flatMap(({ lines }) => lines), ["one", "two", "three"]);
  });

  for (const [how, end] of [
    ["closed", (socket: Client) => void socket.send({ type: "logs-close", streamId: 7 })],
    ["disconnected", (socket: Client) => void socket.socket.close()],
  ] as const) {
    it(`release the container's stream when ${how}`, async () => {
      await start();
      const socket = await connected();
      await openLogs(socket, 7);
      end(socket);
      await until(() => logs[0].destroyed, "the log stream to be destroyed");
    });
  }
});

describe("an invalid container id", () => {
  it("is refused without dropping the connection", async () => {
    await start();
    const socket = await connected();
    assert.equal(await openTerminal(socket, 1, "../etc"), "Failed to open the terminal");
    assert.equal(await openLogs(socket, 2, "../etc"), "Failed to connect to log stream");
    assert.deepEqual([terminals.length, logs.length, socket.closeCode], [0, 0, null]);
  });
});

describe("malformed messages", () => {
  for (const message of [
    JSON.stringify({ type: "terminal-open", streamId: 1, containerId: CONTAINER_ID, size: { cols: 0, rows: 24 } }),
    JSON.stringify({ type: "terminal-open", streamId: 1, containerId: CONTAINER_ID }),
    JSON.stringify({ type: "terminal-input", streamId: 1, data: { data: "x" } }),
    JSON.stringify({ type: "toString" }),
    JSON.stringify(HELLO),
    "not JSON",
    new Uint8Array([1, 2, 3]),
    "x".repeat(1_000_001),
  ]) {
    it(`disconnect the sender of ${String(message).slice(0, 100)} without harming the server`, async () => {
      await start();
      const client = await connected();
      client.socket.send(message);
      await client.closed;
      assert.equal(terminals.length, 0);
      await connected();
    });
  }
});
