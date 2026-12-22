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
  stop: () => void;
}

export function createTelemetry(env: TelemetryEnvironment): Telemetry {
  const buffer: TelemetryEntry[] = [];
  let seq = 0;
  let dropped = 0;
  let inFlight = false;

  function record(type: string, detail: TelemetryDetail = {}): void {
    buffer.push({ seq: seq++, at: env.now(), type, detail: { ...env.context(), ...detail } });
    while (buffer.length > TELEMETRY_BUFFER_LIMIT) {
      buffer.shift();
      dropped += 1;
    }
  }

  function recordSendFailure(error: string, durationMs: number): void {
    const last = buffer[buffer.length - 1];
    if (last?.type === SEND_FAILED) {
      last.detail = { ...last.detail, failures: Number(last.detail.failures) + 1, lastAt: env.now(), lastError: error, lastDurationMs: durationMs };
      return;
    }
    record(SEND_FAILED, { failures: 1, error, durationMs });
  }

  async function flush(): Promise<void> {
    if (inFlight || buffer.length === 0) return;
    inFlight = true;
    const entries = buffer.slice(0, TELEMETRY_BATCH_LIMIT);
    const droppedInBatch = dropped;
    const startedAt = env.now();
    try {
      await env.send({ sessionId: env.sessionId, userAgent: env.userAgent, dropped: droppedInBatch, entries });
      const lastSeq = entries[entries.length - 1].seq;
      while (buffer.length > 0 && buffer[0].seq <= lastSeq) buffer.shift();
      dropped -= droppedInBatch;
    } catch (err) {
      recordSendFailure(err instanceof Error ? `${err.name}: ${err.message}` : String(err), env.now() - startedAt);
    } finally {
      inFlight = false;
    }
  }

  const timer = setInterval(() => void flush(), TELEMETRY_FLUSH_MS);

  return {
    record,
    flush,
    stop: () => clearInterval(timer),
  };
}
