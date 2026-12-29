import type { IncomingMessage, Server as HttpServer, ServerResponse } from "node:http";
import { finished, type Readable } from "node:stream";
import { Server, type Socket } from "socket.io";
import { z } from "zod";
import { onAppEvent } from "./app-events.js";
import type { ConnectionLog } from "./connection-log.js";
import type { TerminalAttachment } from "./container-exec.js";
import { SocketStreams, relay } from "./socket-streams.js";
import type { ClientToServerEvents, ServerToClientEvents, TerminalSize } from "./types.js";
import { isValidContainerId } from "./validation.js";

const PING_INTERVAL_MS = 10_000;
const PING_TIMEOUT_MS = 10_000;
const RECOVERY_WINDOW_MS = 2 * 60 * 1000;

export interface RealtimeDeps {
  isAuthorized: (req: IncomingMessage) => boolean;
  attachTerminal: (containerId: string, size: TerminalSize) => Promise<TerminalAttachment>;
  openLogLines: (containerId: string) => Promise<Readable>;
  connections: ConnectionLog;
}

export interface Realtime {
  close: () => Promise<void>;
}

interface LogSource {
  lines: Readable;
  dispose: () => Promise<void>;
}

type RealtimeSocket = Socket<ClientToServerEvents, ServerToClientEvents>;

const streamId = z.number().int().nonnegative();
const size = z.object({ cols: z.number().int().min(1).max(1000), rows: z.number().int().min(1).max(1000) });
const ack = z.custom<(error: string | null) => void>((value) => typeof value === "function");

const clientEventSchemas: Record<keyof ClientToServerEvents, z.ZodType> = {
  "terminal-open": z.tuple([streamId, z.string(), size, ack]),
  "terminal-input": z.tuple([streamId, z.string()]),
  "terminal-resize": z.tuple([streamId, size]),
  "terminal-close": z.tuple([streamId]),
  "logs-open": z.tuple([streamId, z.string(), ack]),
  "logs-close": z.tuple([streamId]),
};

function assertContainerId(id: string): void {
  if (!isValidContainerId(id)) throw new Error(`Invalid container ID ${JSON.stringify(id)}`);
}

function isSameOrigin(req: IncomingMessage): boolean {
  const { origin, host } = req.headers;
  if (origin === undefined) return true;
  const target = `http://${host}`;
  if (host === undefined || !URL.canParse(origin) || !URL.canParse(target)) return false;
  return new URL(origin).hostname === new URL(target).hostname;
}

function isJsonp(req: IncomingMessage): boolean {
  return new URL(req.url ?? "", "http://localhost").searchParams.has("j");
}

function refuseOtherSites(req: IncomingMessage, res: ServerResponse, next: (err?: Error) => void): void {
  if (isSameOrigin(req) && !isJsonp(req)) return next();
  res.statusCode = 403;
  res.end();
  next(new Error("Refused a request from another site"));
}

function validateClientEvents(socket: RealtimeSocket): void {
  socket.use(([event, ...args], next) => {
    const schema = Object.hasOwn(clientEventSchemas, event) ? clientEventSchemas[event as keyof ClientToServerEvents] : null;
    const problem = schema ? schema.safeParse(args).error : new Error("unknown event");
    next(problem && new Error(`Rejected '${event}': ${problem.message}`));
  });
  socket.on("error", (err) => {
    console.error(`Disconnecting socket ${socket.id}:`, err);
    socket.disconnect(true);
  });
}

function serveTerminals(socket: RealtimeSocket, terminals: SocketStreams<TerminalAttachment>, deps: RealtimeDeps): void {
  socket.on("terminal-open", async (id, containerId, size, ack) => {
    try {
      assertContainerId(containerId);
      const terminal = await terminals.open(id, () => deps.attachTerminal(containerId, size));
      if (!terminal) return;
      ack(null);
      relay<Buffer<ArrayBuffer>>(terminal.stream, (data, received) => socket.emit("terminal-output", id, data, received));
      finished(terminal.stream, { writable: false }, async () => {
        if (terminals.get(id) !== terminal) return;
        const reason = await terminal.exitReason().catch((err) => {
          console.error(`Could not tell why terminal ${id} ended:`, err);
          return "The terminal session ended";
        });
        if (terminals.close(id)) socket.emit("terminal-closed", id, reason);
      });
    } catch (err) {
      console.error(`Failed to open a terminal in container ${containerId}:`, err);
      ack("Failed to open the terminal");
    }
  });
  socket.on("terminal-input", (id, data) => {
    terminals.get(id)?.stream.write(data);
  });
  socket.on("terminal-resize", (id, size) => {
    terminals.get(id)?.resize(size).catch((err) => console.error(`Failed to resize terminal ${id}:`, err));
  });
  socket.on("terminal-close", (id) => {
    terminals.close(id);
  });
}

function serveLogs(socket: RealtimeSocket, logs: SocketStreams<LogSource>, deps: RealtimeDeps): void {
  socket.on("logs-open", async (id, containerId, ack) => {
    try {
      assertContainerId(containerId);
      const source = await logs.open(id, async () => {
        const lines = await deps.openLogLines(containerId);
        return { lines, dispose: async () => void lines.destroy() };
      });
      if (!source) return;
      ack(null);
      relay<string[]>(source.lines, (lines, received) => socket.emit("log-lines", id, lines, received));
      finished(source.lines, (err) => {
        if (!logs.close(id)) return;
        if (err) console.error(`The log stream of container ${containerId} failed:`, err);
        socket.emit("log-ended", id);
      });
    } catch (err) {
      console.error(`Failed to stream the logs of container ${containerId}:`, err);
      ack("Failed to connect to log stream");
    }
  });
  socket.on("logs-close", (id) => {
    logs.close(id);
  });
}

function recordConnection(socket: RealtimeSocket, connections: ConnectionLog): void {
  const describe = () => ({
    socketId: socket.id,
    transport: socket.conn.transport.name,
    recovered: socket.recovered,
    userAgent: socket.handshake.headers["user-agent"] ?? null,
  });
  connections.add({ event: "connect", ...describe(), reason: null });
  socket.on("disconnect", (reason) => connections.add({ event: "disconnect", ...describe(), reason }));
}

export function createRealtime(httpServer: HttpServer, deps: RealtimeDeps): Realtime {
  const terminals = new Set<SocketStreams<TerminalAttachment>>();
  const io = new Server<ClientToServerEvents, ServerToClientEvents>(httpServer, {
    allowRequest: (req, decide) => decide(null, deps.isAuthorized(req)),
    pingInterval: PING_INTERVAL_MS,
    pingTimeout: PING_TIMEOUT_MS,
    connectionStateRecovery: { maxDisconnectionDuration: RECOVERY_WINDOW_MS },
    serveClient: false,
  });

  io.engine.use(refuseOtherSites);
  io.engine.on("connection_error", (err: { req: IncomingMessage; message: string }) => {
    deps.connections.add({
      event: "refused",
      socketId: null,
      transport: new URL(err.req.url ?? "", "http://localhost").searchParams.get("transport"),
      recovered: null,
      reason: err.message,
      userAgent: err.req.headers["user-agent"] ?? null,
    });
  });

  io.on("connection", (socket) => {
    recordConnection(socket, deps.connections);
    validateClientEvents(socket);

    const socketTerminals = new SocketStreams<TerminalAttachment>();
    const socketLogs = new SocketStreams<LogSource>();
    terminals.add(socketTerminals);
    serveTerminals(socket, socketTerminals, deps);
    serveLogs(socket, socketLogs, deps);
    socket.on("disconnect", () => {
      socketTerminals.closeAll();
      socketLogs.closeAll();
      void socketTerminals.settled().then(() => terminals.delete(socketTerminals));
    });
  });

  const stopForwarding = onAppEvent((type, payload) => {
    (io.emit as (type: string, payload: unknown) => void).call(io, type, payload);
  });

  return {
    close: async () => {
      stopForwarding();
      await io.close();
      await Promise.all([...terminals].map((streams) => streams.settled()));
    },
  };
}
