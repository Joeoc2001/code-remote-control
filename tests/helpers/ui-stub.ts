import { spawn } from "node:child_process";
import { once } from "node:events";
import { existsSync } from "node:fs";
import { join } from "node:path";
import { createInterface } from "node:readline";
import { finished, type Duplex, type Readable } from "node:stream";
import { fileURLToPath } from "node:url";
import type { AppEvents, TerminalSize } from "./protocol.ts";

export const repoRoot = fileURLToPath(new URL("../..", import.meta.url));
const UI_STUB_BIN = process.env.CRC_UI_STUB_BIN ?? join(repoRoot, "target/debug/ui-stub");
const CONNECTION_PREFIX = "[connection] ";

export interface ConnectionRecord {
  event: "connect" | "disconnect" | "refused";
  at: string;
  socketId: string | null;
  reason: string | null;
  userAgent: string | null;
  pageId?: string;
  pageConnections?: number;
  lastEnd?: string | null;
  hungHandshakes?: number;
  hiddenMs?: number;
}

export interface TerminalAttachment {
  stream: Duplex;
  resize: (size: TerminalSize) => Promise<void>;
  exitReason: () => Promise<string>;
  dispose: () => Promise<void>;
}

export interface StreamSources {
  attachTerminal: (containerId: string, size: TerminalSize) => Promise<TerminalAttachment>;
  openLogLines: (containerId: string) => Promise<Readable>;
}

export type RealtimeBehaviour = "served" | "hangingHandshake" | "silent";

export interface UiStub {
  origin: string;
  connections: ConnectionRecord[];
  unstubbedRequests: string[];
  sendEvent: <Type extends keyof AppEvents>(event: Type, payload: AppEvents[Type]) => void;
  setStub: (path: string, response: unknown) => void;
  setReachable: (reachable: boolean) => void;
  setAuthorized: (authorized: boolean) => void;
  setRealtime: (behaviour: RealtimeBehaviour) => void;
  setHung: (path: string, hung: boolean) => void;
  setFailing: (path: string, failing: boolean) => void;
  setMissing: (path: string, missing: boolean) => void;
  restart: () => Promise<void>;
  stop: () => Promise<void>;
}

type UiStubEvent =
  | { event: "listening"; port: number }
  | { event: "unstubbedRequest"; path: string }
  | { event: "attachTerminal"; request: number; containerId: string; size: TerminalSize }
  | { event: "terminalInput"; terminal: number; data: number[] }
  | { event: "terminalResize"; terminal: number; size: TerminalSize }
  | { event: "terminalExitReason"; request: number; terminal: number }
  | { event: "disposeTerminal"; request: number; terminal: number }
  | { event: "openLog"; request: number; containerId: string }
  | { event: "closeLog"; log: number };

const unserved: StreamSources = {
  attachTerminal: async () => {
    throw new Error("this harness serves no terminals");
  },
  openLogLines: async () => {
    throw new Error("this harness serves no logs");
  },
};

if (!existsSync(UI_STUB_BIN)) {
  throw new Error(`${UI_STUB_BIN} does not exist: run 'cargo build --bin ui-stub' or set CRC_UI_STUB_BIN`);
}

export async function startUiStub(
  options: { clientDist?: string; accessToken?: string; streams?: Partial<StreamSources> } = {},
): Promise<UiStub> {
  const sources = { ...unserved, ...options.streams };
  const connections: ConnectionRecord[] = [];
  const unstubbedRequests: string[] = [];
  const terminals = new Map<number, TerminalAttachment>();
  const logs = new Map<number, Readable>();
  const listeners: Array<(port: number) => void> = [];
  let stopping = false;

  const { CRC_CLIENT_DIST: _dist, CRC_ACCESS_TOKEN: _token, ...env } = process.env;
  const child = spawn(UI_STUB_BIN, {
    env: {
      ...env,
      ...(options.clientDist === undefined ? {} : { CRC_CLIENT_DIST: options.clientDist }),
      ...(options.accessToken === undefined ? {} : { CRC_ACCESS_TOKEN: options.accessToken }),
    },
    stdio: ["pipe", "pipe", "inherit"],
  });
  child.on("exit", (code, signal) => {
    if (!stopping) throw new Error(`ui-stub ended unexpectedly with ${code ?? signal}`);
  });
  child.stdin.on("error", (error) => {
    if (!stopping) throw error;
  });

  const send = (command: string, fields: object = {}) => {
    if (!stopping) child.stdin.write(`${JSON.stringify({ command, ...fields })}\n`);
  };

  async function reply(request: number, answer: () => Promise<unknown>): Promise<boolean> {
    try {
      send("reply", { request, value: (await answer()) ?? null });
      return true;
    } catch (error) {
      send("reply", { request, value: null, error: String(error) });
      return false;
    }
  }

  async function attachTerminal(terminal: number, containerId: string, size: TerminalSize): Promise<void> {
    const attached = await reply(terminal, async () => {
      terminals.set(terminal, await sources.attachTerminal(containerId, size));
    });
    if (!attached) return;
    const { stream } = terminals.get(terminal)!;
    stream.on("data", (data: Buffer) => send("terminalOutput", { terminal, data: [...data] }));
    finished(stream, { writable: false }, (error) => send("terminalEnd", { terminal, error: error?.message }));
  }

  async function openLog(log: number, containerId: string): Promise<void> {
    const opened = await reply(log, async () => {
      logs.set(log, await sources.openLogLines(containerId));
    });
    if (!opened) return;
    const stream = logs.get(log)!;
    stream.on("data", (lines: string[]) => send("logLines", { log, lines }));
    finished(stream, (error) => send("logEnd", { log, error: error?.message }));
  }

  function handle(event: UiStubEvent): void {
    switch (event.event) {
      case "listening":
        listeners.shift()!(event.port);
        break;
      case "unstubbedRequest":
        unstubbedRequests.push(event.path);
        break;
      case "attachTerminal":
        void attachTerminal(event.request, event.containerId, event.size);
        break;
      case "terminalInput":
        terminals.get(event.terminal)!.stream.write(Buffer.from(event.data));
        break;
      case "terminalResize":
        void terminals.get(event.terminal)!.resize(event.size);
        break;
      case "terminalExitReason":
        void reply(event.request, () => terminals.get(event.terminal)!.exitReason());
        break;
      case "disposeTerminal":
        void reply(event.request, () => terminals.get(event.terminal)!.dispose());
        break;
      case "openLog":
        void openLog(event.request, event.containerId);
        break;
      case "closeLog":
        logs.get(event.log)!.destroy();
        break;
    }
  }

  createInterface({ input: child.stdout }).on("line", (line) => {
    if (line.startsWith(CONNECTION_PREFIX)) connections.push(JSON.parse(line.slice(CONNECTION_PREFIX.length)));
    else if (line.startsWith("{")) handle(JSON.parse(line));
  });
  const listening = () => new Promise<number>((resolve) => listeners.push(resolve));

  const port = await listening();
  return {
    origin: `http://127.0.0.1:${port}`,
    connections,
    unstubbedRequests,
    sendEvent: (event, payload) => send("sendEvent", { event, payload }),
    setStub: (path, response) => send("setStub", { path, response }),
    setReachable: (reachable) => send("setReachable", { reachable }),
    setAuthorized: (authorized) => send("setAuthorized", { authorized }),
    setRealtime: (behaviour) => send("setRealtime", { behaviour }),
    setHung: (path, hung) => send("setHung", { path, hung }),
    setFailing: (path, failing) => send("setFailing", { path, failing }),
    setMissing: (path, missing) => send("setMissing", { path, missing }),
    restart: async () => {
      const restarted = listening();
      send("restart");
      await restarted;
    },
    stop: async () => {
      stopping = true;
      const exited = once(child, "exit");
      child.stdin.end();
      await exited;
    },
  };
}
