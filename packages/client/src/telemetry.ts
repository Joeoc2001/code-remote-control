export const TELEMETRY_FLUSH_MS = 5000;
export const TELEMETRY_BUFFER_LIMIT = 500;
export const TELEMETRY_BATCH_LIMIT = 100;
const SEND_FAILED = "telemetry-send-failed";

export type TelemetryDetail = Record<string, string | number | boolean | null>;

export interface TelemetryEntry {
  seq: number;
  at: number;
  type: string;
  detail: TelemetryDetail;
}

export interface TelemetryBatch {
  sessionId: string;
  userAgent: string;
  dropped: number;
  entries: TelemetryEntry[];
}

export interface TelemetryEnvironment {
  sessionId: string;
  userAgent: string;
  now: () => number;
  context: () => TelemetryDetail;
  send: (batch: TelemetryBatch) => Promise<void>;
}

export interface Telemetry {
  record: (type: string, detail?: TelemetryDetail) => void;
  flush: () => Promise<void>;
  flushUnsent: () => Promise<void>;
  stop: () => void;
}

export function createTelemetry(env: TelemetryEnvironment): Telemetry {
  let buffer: TelemetryEntry[] = [];
  let seq = 0;
  let dropped = 0;
  const inFlight = new Set<number>();

  function record(type: string, detail: TelemetryDetail = {}): void {
    buffer.push({ seq: seq++, at: env.now(), type, detail: { ...env.context(), ...detail } });
    while (buffer.length > TELEMETRY_BUFFER_LIMIT) {
      buffer.shift();
      dropped += 1;
    }
  }

  function recordSendFailure(error: string, durationMs: number): void {
    const last = buffer[buffer.length - 1];
    if (last?.type === SEND_FAILED && !inFlight.has(last.seq)) {
      last.detail = { ...last.detail, failures: Number(last.detail.failures) + 1, lastAt: env.now(), lastError: error, lastDurationMs: durationMs };
      return;
    }
    record(SEND_FAILED, { failures: 1, error, durationMs });
  }

  async function sendBatch(entries: TelemetryEntry[]): Promise<void> {
    const sent = new Set(entries.map((entry) => entry.seq));
    for (const seq of sent) inFlight.add(seq);
    const droppedInBatch = dropped;
    dropped = 0;
    const startedAt = env.now();
    let failure: string | null = null;
    try {
      await env.send({ sessionId: env.sessionId, userAgent: env.userAgent, dropped: droppedInBatch, entries });
      buffer = buffer.filter((entry) => !sent.has(entry.seq));
    } catch (err) {
      dropped += droppedInBatch;
      failure = err instanceof Error ? `${err.name}: ${err.message}` : String(err);
    } finally {
      for (const seq of sent) inFlight.delete(seq);
    }
    if (failure !== null) recordSendFailure(failure, env.now() - startedAt);
  }

  async function flush(): Promise<void> {
    if (inFlight.size > 0 || buffer.length === 0) return;
    await sendBatch(buffer.slice(0, TELEMETRY_BATCH_LIMIT));
  }

  async function flushUnsent(): Promise<void> {
    const unsent = buffer.filter((entry) => !inFlight.has(entry.seq));
    const sends: Promise<void>[] = [];
    for (let start = 0; start < unsent.length; start += TELEMETRY_BATCH_LIMIT) {
      sends.push(sendBatch(unsent.slice(start, start + TELEMETRY_BATCH_LIMIT)));
    }
    await Promise.all(sends);
  }

  const timer = setInterval(() => void flush(), TELEMETRY_FLUSH_MS);

  return {
    record,
    flush,
    flushUnsent,
    stop: () => clearInterval(timer),
  };
}

export function flushWhenLeaving(telemetry: Telemetry, window: EventTarget, document: { readonly hidden: boolean }): void {
  window.addEventListener("visibilitychange", () => {
    if (document.hidden) void telemetry.flushUnsent();
  });
  window.addEventListener("pagehide", () => void telemetry.flushUnsent());
}
