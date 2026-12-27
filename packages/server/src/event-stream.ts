import { Router, type Response } from "express";
import crypto from "node:crypto";

export const EVENT_STREAM_HEARTBEAT_MS = 15000;
export const EVENT_STREAM_RETRY_MS = 1000;
export const EVENT_STREAM_RECORDS_RETAINED = 1000;

const HEARTBEAT = "event: heartbeat\ndata: {}\n\n";

export interface EventStreamDeps {
  addClient: (client: { id: string; res: Response }) => void;
  removeClient: (id: string) => void;
  log: (line: string) => void;
  heartbeatMs: number;
}

export interface EventStreamRecord {
  clientId: string;
  session: string | null;
  source: string | null;
  remote: string | null;
  userAgent: string | null;
  openedAt: number;
  closedAt: number | null;
  durationMs: number;
  heartbeats: number;
  backedUpHeartbeats: number;
}

type StoredEventStream = Omit<EventStreamRecord, "durationMs">;

function evictOldestClosed(records: StoredEventStream[]): void {
  while (records.length > EVENT_STREAM_RECORDS_RETAINED) {
    const oldestClosed = records.findIndex((record) => record.closedAt !== null);
    if (oldestClosed === -1) return;
    records.splice(oldestClosed, 1);
  }
}

export function createEventStreamRouter(deps: EventStreamDeps): Router {
  const router = Router();
  const records: StoredEventStream[] = [];

  router.get("/api/ping", (_req, res) => {
    res.setHeader("Cache-Control", "no-store");
    res.status(204).end();
  });

  router.get("/api/event-streams", (req, res) => {
    const session = req.query.session;
    if (session !== undefined && typeof session !== "string") {
      res.status(400).json({ error: "session must be a string" });
      return;
    }
    const now = Date.now();
    const streams: EventStreamRecord[] = records
      .filter((record) => session === undefined || record.session === session)
      .map((record) => ({ ...record, durationMs: (record.closedAt ?? now) - record.openedAt }));
    res.json(streams);
  });

  router.get("/api/events", (req, res) => {
    res.setHeader("Content-Type", "text/event-stream");
    res.setHeader("Cache-Control", "no-cache, no-transform");
    res.setHeader("Connection", "keep-alive");
    res.setHeader("X-Accel-Buffering", "no");
    res.flushHeaders();
    res.write(`retry: ${EVENT_STREAM_RETRY_MS}\n${HEARTBEAT}`);

    const clientId = crypto.randomUUID();
    const stream = {
      clientId,
      session: typeof req.query.session === "string" ? req.query.session : null,
      source: typeof req.query.source === "string" ? req.query.source : null,
    };
    const origin = { remote: req.socket.remoteAddress ?? null, userAgent: req.get("user-agent") ?? null };
    const record: StoredEventStream = {
      ...stream,
      ...origin,
      openedAt: Date.now(),
      closedAt: null,
      heartbeats: 0,
      backedUpHeartbeats: 0,
    };
    records.push(record);
    evictOldestClosed(records);
    deps.log(`[event-stream] open ${JSON.stringify({ ...stream, ...origin })}`);
    deps.addClient({ id: clientId, res });

    const heartbeat = setInterval(() => {
      record.heartbeats += 1;
      if (!res.write(HEARTBEAT)) record.backedUpHeartbeats += 1;
    }, deps.heartbeatMs);

    req.on("close", () => {
      clearInterval(heartbeat);
      deps.removeClient(clientId);
      record.closedAt = Date.now();
      const { heartbeats, backedUpHeartbeats } = record;
      deps.log(`[event-stream] close ${JSON.stringify({ ...stream, durationMs: record.closedAt - record.openedAt, heartbeats, backedUpHeartbeats })}`);
    });
  });

  return router;
}
