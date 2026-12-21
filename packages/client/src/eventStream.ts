export const RETRY_BASE_MS = 1000;
export const RETRY_CAP_MS = 10000;
export const STALE_STREAM_MS = 40000;
export const LIVENESS_CHECK_MS = 5000;
export const CONNECT_TIMEOUT_MS = 10000;
export const RESUME_RECONNECT_MS = 30000;
export const ESCALATE_AFTER_TIMEOUTS = 3;

const CONNECTING = 0;
const OPEN = 1;
const CLOSED = 2;

export interface EventSourceLike {
  readonly readyState: number;
  onopen: ((event: Event) => void) | null;
  onerror: ((event: Event) => void) | null;
  addEventListener(type: string, listener: (event: MessageEvent) => void): void;
  close(): void;
}

export interface ProbeResult {
  ok: boolean;
  status: number | null;
  durationMs: number;
  error: string | null;
}

export interface EventStreamEnvironment {
  createSource: (sourceId: number) => EventSourceLike;
  window: EventTarget;
  document: EventTarget & { readonly hidden: boolean };
  now: () => number;
  log: (type: string, detail: Record<string, string | number | boolean | null>) => void;
  probe: () => Promise<ProbeResult>;
  reload: () => boolean;
}

export type ConnectReason = "initial" | "retry" | "revive" | "liveness" | "connect-timeout" | "suspended";

export interface EventStreamStatus {
  onOpen: (reopened: boolean) => void;
  onError: () => void;
}

export function retryDelayMs(attempt: number): number {
  return Math.min(RETRY_BASE_MS * 2 ** attempt, RETRY_CAP_MS);
}

export function openEventStream(
  env: EventStreamEnvironment,
  listeners: Record<string, (data: string) => void>,
  status: EventStreamStatus,
): () => void {
  let source: EventSourceLike;
  let sourceId = 0;
  let lastAliveAt = env.now();
  let attempt = 0;
  let everOpened = false;
  let connectingSince: number | null = null;
  let lastLivenessAt = env.now();
  let hiddenSince: number | null = env.document.hidden ? env.now() : null;
  let offlineSeen = false;
  let consecutiveTimeouts = 0;
  let stopped = false;
  let retryTimer: ReturnType<typeof setTimeout> | null = null;

  function clearRetry(): void {
    if (retryTimer !== null) clearTimeout(retryTimer);
    retryTimer = null;
  }

  function scheduleRetry(reason: ConnectReason): void {
    if (retryTimer !== null) return;
    const delayMs = retryDelayMs(attempt);
    env.log("event-stream-retry-scheduled", { source: sourceId, attempt, delayMs });
    retryTimer = setTimeout(() => {
      retryTimer = null;
      connect(reason);
    }, delayMs);
    attempt += 1;
  }

  function silentMs(): number {
    return env.now() - lastAliveAt;
  }

  function connect(reason: ConnectReason): void {
    if (source !== undefined) {
      env.log("event-stream-replace", { source: sourceId, readyState: source.readyState, silentMs: silentMs(), reason });
    }
    source?.close();
    clearRetry();
    offlineSeen = false;
    lastAliveAt = env.now();
    connectingSince = env.now();
    lastLivenessAt = env.now();
    sourceId += 1;
    const id = sourceId;
    env.log("event-stream-connect", { source: id, reason, attempt });
    const current = env.createSource(id);
    source = current;

    const isCurrent = () => id === sourceId;

    for (const [type, listener] of Object.entries(listeners)) {
      current.addEventListener(type, (event) => {
        if (!isCurrent()) return;
        lastAliveAt = env.now();
        listener(event.data);
      });
    }
    current.addEventListener("heartbeat", () => {
      if (isCurrent()) lastAliveAt = env.now();
    });

    current.onopen = () => {
      env.log("event-stream-open", { source: id, current: isCurrent(), reopened: everOpened, connectingMs: silentMs() });
      if (!isCurrent()) return;
      attempt = 0;
      consecutiveTimeouts = 0;
      lastAliveAt = env.now();
      connectingSince = null;
      status.onOpen(everOpened);
      everOpened = true;
    };

    current.onerror = () => {
      env.log("event-stream-error", { source: id, current: isCurrent(), readyState: current.readyState, silentMs: silentMs() });
      if (!isCurrent()) return;
      status.onError();
      consecutiveTimeouts = 0;
      if (connectingSince === null) connectingSince = env.now();
      if (current.readyState === CLOSED) scheduleRetry("retry");
    };
  }

  function isStale(): boolean {
    return silentMs() > STALE_STREAM_MS;
  }

  function connectingMs(): number | null {
    return connectingSince === null ? null : env.now() - connectingSince;
  }

  function isConnectTimedOut(): boolean {
    const elapsed = connectingMs();
    return source.readyState === CONNECTING && elapsed !== null && elapsed > CONNECT_TIMEOUT_MS;
  }

  async function probeAfterTimeout(timedOutSource: number): Promise<void> {
    const result = await env.probe();
    env.log("event-stream-probe", { source: timedOutSource, ...result });
    if (stopped || env.document.hidden || !result.ok || consecutiveTimeouts < ESCALATE_AFTER_TIMEOUTS) return;
    env.log("event-stream-escalate", { source: timedOutSource, timeouts: consecutiveTimeouts, reloading: env.reload() });
  }

  function handleConnectTimeout(): void {
    source.close();
    connectingSince = null;
    consecutiveTimeouts += 1;
    status.onError();
    scheduleRetry("connect-timeout");
    void probeAfterTimeout(sourceId);
  }

  function revive(trigger: string): void {
    const hiddenForMs = hiddenSince === null ? 0 : env.now() - hiddenSince;
    if (!env.document.hidden) {
      hiddenSince = null;
      lastLivenessAt = env.now();
    }
    const reconnect = !env.document.hidden && (offlineSeen || source.readyState !== OPEN || isStale() || hiddenForMs > RESUME_RECONNECT_MS);
    env.log("event-stream-revive-check", {
      trigger,
      source: sourceId,
      readyState: source.readyState,
      silentMs: silentMs(),
      hiddenForMs,
      offlineSeen,
      retryPending: retryTimer !== null,
      reconnect,
    });
    if (reconnect) {
      attempt = 0;
      connect("revive");
    }
  }

  function markHidden(): void {
    if (hiddenSince === null) hiddenSince = env.now();
  }

  function onVisibilityChange(): void {
    if (env.document.hidden) markHidden();
    revive("visibilitychange");
  }

  function onOnline(): void {
    revive("online");
  }

  function onOffline(): void {
    offlineSeen = true;
    env.log("event-stream-offline", { source: sourceId, readyState: source.readyState, silentMs: silentMs() });
  }

  function onPageShow(event: Event): void {
    const persisted = (event as PageTransitionEvent).persisted;
    env.log("event-stream-pageshow", { persisted });
    if (persisted) revive("pageshow");
  }

  function onPageHide(event: Event): void {
    markHidden();
    env.log("event-stream-pagehide", { persisted: (event as PageTransitionEvent).persisted, source: sourceId });
  }

  function livenessReconnectReason(sinceLastCheckMs: number): ConnectReason | null {
    if (env.document.hidden) return null;
    if (sinceLastCheckMs > RESUME_RECONNECT_MS) return "suspended";
    if (source.readyState === OPEN && isStale()) return "liveness";
    if (isConnectTimedOut()) return "connect-timeout";
    return null;
  }

  const livenessTimer = setInterval(() => {
    const sinceLastCheckMs = env.now() - lastLivenessAt;
    lastLivenessAt = env.now();
    const reason = livenessReconnectReason(sinceLastCheckMs);
    if (source.readyState !== OPEN || reason !== null || sinceLastCheckMs > 2 * LIVENESS_CHECK_MS) {
      env.log("event-stream-liveness", {
        source: sourceId,
        readyState: source.readyState,
        silentMs: silentMs(),
        connectingMs: connectingMs(),
        sinceLastCheckMs,
        retryPending: retryTimer !== null,
        reconnect: reason,
      });
    }
    if (reason === "connect-timeout") handleConnectTimeout();
    else if (reason !== null) connect(reason);
  }, LIVENESS_CHECK_MS);

  env.document.addEventListener("visibilitychange", onVisibilityChange);
  env.window.addEventListener("pageshow", onPageShow);
  env.window.addEventListener("pagehide", onPageHide, { capture: true });
  env.window.addEventListener("online", onOnline);
  env.window.addEventListener("offline", onOffline);

  connect("initial");

  return () => {
    stopped = true;
    env.log("event-stream-unsubscribe", { source: sourceId, readyState: source.readyState });
    clearInterval(livenessTimer);
    clearRetry();
    env.document.removeEventListener("visibilitychange", onVisibilityChange);
    env.window.removeEventListener("pageshow", onPageShow);
    env.window.removeEventListener("pagehide", onPageHide, { capture: true });
    env.window.removeEventListener("online", onOnline);
    env.window.removeEventListener("offline", onOffline);
    source.close();
  };
}
