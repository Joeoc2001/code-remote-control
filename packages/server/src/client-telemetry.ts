import { Router } from "express";

export const CLIENT_TELEMETRY_RETAINED = 5000;

type DetailValue = string | number | boolean | null;

export interface ClientTelemetryRecord {
  receivedAt: number;
  sessionId: string;
  userAgent: string;
  seq: number;
  at: number;
  type: string;
  detail: Record<string, DetailValue>;
}

export interface ClientTelemetryDeps {
  now(): number;
  log(line: string): void;
}

function isDetail(value: unknown): value is Record<string, DetailValue> {
  if (typeof value !== "object" || value === null || Array.isArray(value)) return false;
  return Object.values(value).every(
    (v) => v === null || typeof v === "string" || typeof v === "number" || typeof v === "boolean",
  );
}

function parseBatch(body: unknown): { sessionId: string; userAgent: string; dropped: number; entries: Omit<ClientTelemetryRecord, "receivedAt" | "sessionId" | "userAgent">[] } | string {
  if (typeof body !== "object" || body === null) return "body must be an object";
  const { sessionId, userAgent, dropped, entries } = body as Record<string, unknown>;
  if (typeof sessionId !== "string" || sessionId === "") return "sessionId must be a non-empty string";
  if (typeof userAgent !== "string") return "userAgent must be a string";
  if (typeof dropped !== "number") return "dropped must be a number";
  if (!Array.isArray(entries)) return "entries must be an array";
  for (const entry of entries) {
    if (typeof entry !== "object" || entry === null) return "each entry must be an object";
    const { seq, at, type, detail } = entry as Record<string, unknown>;
    if (typeof seq !== "number" || typeof at !== "number" || typeof type !== "string" || !isDetail(detail)) {
      return "each entry needs a numeric seq and at, a string type and a flat detail object";
    }
  }
  return { sessionId, userAgent, dropped, entries };
}

export function createClientTelemetryRouter(deps: ClientTelemetryDeps): Router {
  const router = Router();
  const records: ClientTelemetryRecord[] = [];
  const seenSessions = new Set<string>();

  router.post("/api/client-telemetry", (req, res) => {
    const batch = parseBatch(req.body);
    if (typeof batch === "string") {
      res.status(400).json({ error: batch });
      return;
    }
    const receivedAt = deps.now();
    if (!seenSessions.has(batch.sessionId)) {
      seenSessions.add(batch.sessionId);
      deps.log(`[client-telemetry] ${JSON.stringify({ sessionId: batch.sessionId, userAgent: batch.userAgent })}`);
    }
    if (batch.dropped > 0) {
      deps.log(`[client-telemetry] ${JSON.stringify({ sessionId: batch.sessionId, dropped: batch.dropped })}`);
    }
    for (const entry of batch.entries) {
      const record = { receivedAt, sessionId: batch.sessionId, userAgent: batch.userAgent, ...entry };
      records.push(record);
      deps.log(`[client-telemetry] ${JSON.stringify({ sessionId: batch.sessionId, ...entry, lagMs: receivedAt - entry.at })}`);
    }
    records.splice(0, Math.max(0, records.length - CLIENT_TELEMETRY_RETAINED));
    res.status(204).end();
  });

  router.get("/api/client-telemetry", (req, res) => {
    const session = req.query.session;
    if (session !== undefined && typeof session !== "string") {
      res.status(400).json({ error: "session must be a string" });
      return;
    }
    res.json(session === undefined ? records : records.filter((record) => record.sessionId === session));
  });

  return router;
}
