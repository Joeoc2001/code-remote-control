import { io, type Socket } from "socket.io-client";
import type {
  AppEvents,
  ClientToServerEvents,
  ManagedContainer,
  QuickPrompt,
  ServerToClientEvents,
  Task,
  TerminalSize,
  WatchedRepo,
} from "./types";

const CONNECT_TIMEOUT_MS = 10_000;
const TERMINAL_RETRY_MS = 3000;
const HTTP_FORBIDDEN = 403;

export type ConnectionState = "connected" | "disconnected" | "refused";

export interface EventHandlers {
  onContainerUpdated?: (container: ManagedContainer) => void;
  onContainerRemoved?: (id: string) => void;
  onTaskUpdated?: (task: Task) => void;
  onTaskRemoved?: (id: string) => void;
  onQuickPromptUpdated?: (prompt: QuickPrompt) => void;
  onQuickPromptRemoved?: (id: string) => void;
  onWatchedRepoUpdated?: (watch: WatchedRepo) => void;
  onWatchedRepoRemoved?: (id: string) => void;
  onReconnect?: () => void;
}

interface StreamHandlers {
  onOpen: () => void;
  onUnavailable: (reason: string) => void;
}

export interface LogHandlers extends StreamHandlers {
  onLines: (lines: string[]) => void;
  onEnd: () => void;
}

export interface TerminalHandlers extends StreamHandlers {
  size: () => TerminalSize;
  onOutput: (data: Uint8Array, processed: () => void) => void;
}

export interface TerminalConnection {
  input: (data: string) => void;
  resize: (size: TerminalSize) => void;
  close: () => void;
}

const socket: Socket<ServerToClientEvents, ClientToServerEvents> = io({
  transports: ["websocket", "polling"],
  tryAllTransports: true,
  timeout: CONNECT_TIMEOUT_MS,
});

let refused = false;
let lastStreamId = 0;

socket.on("connect", () => {
  refused = false;
});

socket.on("connect_error", (error) => {
  refused = (error as Error & { description?: unknown }).description === HTTP_FORBIDDEN;
  if (refused) socket.disconnect();
});

function whileConnected(listener: () => void): () => void {
  socket.on("connect", listener);
  if (socket.connected) listener();
  return () => socket.off("connect", listener);
}

function on<Event extends keyof ServerToClientEvents>(event: Event, listener: ServerToClientEvents[Event]): () => void {
  const untyped = socket as Socket;
  untyped.on(event as string, listener);
  return () => untyped.off(event as string, listener);
}

function unsubscribeAll(unsubscribes: Array<() => void>): void {
  for (const unsubscribe of unsubscribes) unsubscribe();
}

export function connectionState(): ConnectionState {
  if (socket.connected) return "connected";
  return refused ? "refused" : "disconnected";
}

export function onConnectionStateChange(listener: () => void): () => void {
  socket.on("connect", listener);
  socket.on("disconnect", listener);
  socket.on("connect_error", listener);
  return () => {
    socket.off("connect", listener);
    socket.off("disconnect", listener);
    socket.off("connect_error", listener);
  };
}

export function subscribeToEvents(handlers: EventHandlers): () => void {
  const onConnect = () => {
    if (!socket.recovered) handlers.onReconnect?.();
  };
  const listeners: { [Type in keyof AppEvents]: (payload: AppEvents[Type]) => void } = {
    "container-updated": (container) => handlers.onContainerUpdated?.(container),
    "container-removed": ({ id }) => handlers.onContainerRemoved?.(id),
    "task-updated": (task) => handlers.onTaskUpdated?.(task),
    "task-removed": ({ id }) => handlers.onTaskRemoved?.(id),
    "quick-prompt-updated": (prompt) => handlers.onQuickPromptUpdated?.(prompt),
    "quick-prompt-removed": ({ id }) => handlers.onQuickPromptRemoved?.(id),
    "watched-repo-updated": (watch) => handlers.onWatchedRepoUpdated?.(watch),
    "watched-repo-removed": ({ id }) => handlers.onWatchedRepoRemoved?.(id),
  };
  socket.on("connect", onConnect);
  const unsubscribes = (Object.keys(listeners) as Array<keyof AppEvents>).map((type) =>
    on(type, listeners[type] as ServerToClientEvents[typeof type]),
  );
  return () => {
    socket.off("connect", onConnect);
    unsubscribeAll(unsubscribes);
  };
}

export function openLogs(containerId: string, handlers: LogHandlers): () => void {
  let streamId = 0;
  const unsubscribes = [
    on("log-lines", (id, lines, received) => {
      received();
      if (id === streamId) handlers.onLines(lines);
    }),
    on("log-ended", (id) => {
      if (id === streamId) handlers.onEnd();
    }),
    onConnectionStateChange(() => {
      if (!socket.connected) handlers.onUnavailable("Failed to connect to log stream");
    }),
    whileConnected(() => {
      const id = ++lastStreamId;
      streamId = id;
      socket.emit("logs-open", id, containerId, (error) => {
        if (id !== streamId) return;
        if (error === null) handlers.onOpen();
        else handlers.onUnavailable(error);
      });
    }),
  ];
  return () => {
    unsubscribeAll(unsubscribes);
    if (socket.connected) socket.emit("logs-close", streamId);
    streamId = 0;
  };
}

export function connectTerminal(containerId: string, handlers: TerminalHandlers): TerminalConnection {
  let streamId = 0;
  let retryTimer: ReturnType<typeof setTimeout> | undefined;

  const unavailable = (reason: string) => {
    handlers.onUnavailable(reason);
    retryTimer = setTimeout(open, TERMINAL_RETRY_MS);
  };

  const open = () => {
    clearTimeout(retryTimer);
    if (!socket.connected) return;
    const id = ++lastStreamId;
    streamId = id;
    socket.emit("terminal-open", id, containerId, handlers.size(), (error) => {
      if (id !== streamId) return;
      if (error !== null) {
        unavailable(error);
        return;
      }
      handlers.onOpen();
      socket.emit("terminal-resize", id, handlers.size());
    });
  };

  const unsubscribes = [
    on("terminal-output", (id, data, received) => {
      if (id === streamId) handlers.onOutput(new Uint8Array(data), received);
      else received();
    }),
    on("terminal-closed", (id, reason) => {
      if (id === streamId) unavailable(reason);
    }),
    whileConnected(open),
  ];

  return {
    input: (data) => {
      if (socket.connected) socket.emit("terminal-input", streamId, data);
    },
    resize: (size) => {
      if (socket.connected) socket.emit("terminal-resize", streamId, size);
    },
    close: () => {
      clearTimeout(retryTimer);
      unsubscribeAll(unsubscribes);
      if (socket.connected) socket.emit("terminal-close", streamId);
      streamId = 0;
    },
  };
}
