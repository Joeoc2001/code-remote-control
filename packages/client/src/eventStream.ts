export const RETRY_BASE_MS = 1000;
export const RETRY_CAP_MS = 10000;
export const STALE_STREAM_MS = 75000;
export const LIVENESS_CHECK_MS = 15000;

const OPEN = 1;
const CLOSED = 2;

export interface EventSourceLike {
  readonly readyState: number;
  onopen: ((event: Event) => void) | null;
  onerror: ((event: Event) => void) | null;
  addEventListener(type: string, listener: (event: MessageEvent) => void): void;
  close(): void;
}

export interface EventStreamEnvironment {
  createSource: (sourceId: number) => EventSourceLike;
  window: EventTarget;
  document: EventTarget & { readonly hidden: boolean };
  now: () => number;
  log: (type: string, detail: Record<string, string | number | boolean | null>) => void;
}

export type ConnectReason = "initial" | "retry" | "revive" | "liveness";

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
  let retryTimer: ReturnType<typeof setTimeout> | null = null;

  function clearRetry(): void {
    if (retryTimer !== null) clearTimeout(retryTimer);
    retryTimer = null;
  }

  function scheduleRetry(): void {
    if (retryTimer !== null) return;
    const delayMs = retryDelayMs(attempt);
    env.log("event-stream-retry-scheduled", { source: sourceId, attempt, delayMs });
    retryTimer = setTimeout(() => {
      retryTimer = null;
      connect("retry");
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
    lastAliveAt = env.now();
    sourceId += 1;
    const id = sourceId;
    env.log("event-stream-connect", { source: id, reason, attempt });
    const current = env.createSource(id);
    source = current;

    for (const [type, listener] of Object.entries(listeners)) {
      current.addEventListener(type, (event) => {
        lastAliveAt = env.now();
        listener(event.data);
      });
    }
    current.addEventListener("heartbeat", () => {
      lastAliveAt = env.now();
    });

    current.onopen = () => {
      env.log("event-stream-open", { source: id, reopened: everOpened, connectingMs: silentMs() });
      attempt = 0;
      lastAliveAt = env.now();
      status.onOpen(everOpened);
      everOpened = true;
    };

    current.onerror = () => {
      env.log("event-stream-error", { source: id, current: id === sourceId, readyState: current.readyState, silentMs: silentMs() });
      status.onError();
      if (current.readyState === CLOSED) scheduleRetry();
    };
  }

  function isStale(): boolean {
    return silentMs() > STALE_STREAM_MS;
  }

  function revive(trigger: string): void {
    const reconnect = !env.document.hidden && (source.readyState !== OPEN || isStale());
    env.log("event-stream-revive-check", {
      trigger,
      source: sourceId,
      readyState: source.readyState,
      silentMs: silentMs(),
      retryPending: retryTimer !== null,
      reconnect,
    });
    if (reconnect) {
      attempt = 0;
      connect("revive");
    }
  }

  function onVisibilityChange(): void {
    revive("visibilitychange");
  }

  function onOnline(): void {
    revive("online");
  }

  function onOffline(): void {
    env.log("event-stream-offline", { source: sourceId, readyState: source.readyState, silentMs: silentMs() });
  }

  function onPageShow(event: Event): void {
    const persisted = (event as PageTransitionEvent).persisted;
    env.log("event-stream-pageshow", { persisted });
    if (persisted) revive("pageshow");
  }

  function onPageHide(event: Event): void {
    env.log("event-stream-pagehide", { persisted: (event as PageTransitionEvent).persisted, source: sourceId });
  }

  let lastLivenessAt = env.now();
  const livenessTimer = setInterval(() => {
    const sinceLastCheckMs = env.now() - lastLivenessAt;
    lastLivenessAt = env.now();
    const stale = source.readyState !== CLOSED && isStale();
    if (source.readyState !== OPEN || stale || sinceLastCheckMs > 2 * LIVENESS_CHECK_MS) {
      env.log("event-stream-liveness", {
        source: sourceId,
        readyState: source.readyState,
        silentMs: silentMs(),
        sinceLastCheckMs,
        retryPending: retryTimer !== null,
        reconnect: stale,
      });
    }
    if (stale) connect("liveness");
  }, LIVENESS_CHECK_MS);

  env.document.addEventListener("visibilitychange", onVisibilityChange);
  env.window.addEventListener("pageshow", onPageShow);
  env.window.addEventListener("pagehide", onPageHide);
  env.window.addEventListener("online", onOnline);
  env.window.addEventListener("offline", onOffline);

  connect("initial");

  return () => {
    env.log("event-stream-unsubscribe", { source: sourceId, readyState: source.readyState });
    clearInterval(livenessTimer);
    clearRetry();
    env.document.removeEventListener("visibilitychange", onVisibilityChange);
    env.window.removeEventListener("pageshow", onPageShow);
    env.window.removeEventListener("pagehide", onPageHide);
    env.window.removeEventListener("online", onOnline);
    env.window.removeEventListener("offline", onOffline);
    source.close();
  };
}
