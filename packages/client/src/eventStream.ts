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
  createSource: () => EventSourceLike;
  window: EventTarget;
  document: EventTarget & { readonly hidden: boolean };
  now: () => number;
}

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
    retryTimer = setTimeout(() => {
      retryTimer = null;
      connect();
    }, retryDelayMs(attempt));
    attempt += 1;
  }

  function connect(): void {
    source?.close();
    clearRetry();
    lastAliveAt = env.now();
    const current = env.createSource();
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
      attempt = 0;
      lastAliveAt = env.now();
      status.onOpen(everOpened);
      everOpened = true;
    };

    current.onerror = () => {
      status.onError();
      if (current.readyState === CLOSED) scheduleRetry();
    };
  }

  function isStale(): boolean {
    return env.now() - lastAliveAt > STALE_STREAM_MS;
  }

  function revive(): void {
    if (env.document.hidden) return;
    if (source.readyState !== OPEN || isStale()) {
      attempt = 0;
      connect();
    }
  }

  function onPageShow(event: Event): void {
    if ((event as PageTransitionEvent).persisted) revive();
  }

  const livenessTimer = setInterval(() => {
    if (source.readyState !== CLOSED && isStale()) connect();
  }, LIVENESS_CHECK_MS);

  env.document.addEventListener("visibilitychange", revive);
  env.window.addEventListener("pageshow", onPageShow);
  env.window.addEventListener("online", revive);

  connect();

  return () => {
    clearInterval(livenessTimer);
    clearRetry();
    env.document.removeEventListener("visibilitychange", revive);
    env.window.removeEventListener("pageshow", onPageShow);
    env.window.removeEventListener("online", revive);
    source.close();
  };
}
