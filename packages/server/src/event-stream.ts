import { Router, type Response } from "express";
import crypto from "node:crypto";

export const EVENT_STREAM_HEARTBEAT_MS = 15000;
export const EVENT_STREAM_RETRY_MS = 1000;

const HEARTBEAT = "event: heartbeat\ndata: {}\n\n";

export interface EventStreamDeps {
  addClient: (client: { id: string; res: Response }) => void;
  removeClient: (id: string) => void;
  log: (line: string) => void;
  heartbeatMs: number;
}

export function createEventStreamRouter(deps: EventStreamDeps): Router {
  const router = Router();

  router.get("/api/events", (req, res) => {
    res.setHeader("Content-Type", "text/event-stream");
    res.setHeader("Cache-Control", "no-cache, no-transform");
    res.setHeader("Connection", "keep-alive");
    res.setHeader("X-Accel-Buffering", "no");
    res.flushHeaders();
    res.write(`retry: ${EVENT_STREAM_RETRY_MS}\n${HEARTBEAT}`);

    const clientId = crypto.randomUUID();
    const openedAt = Date.now();
    const stream = {
      clientId,
      session: typeof req.query.session === "string" ? req.query.session : null,
      source: typeof req.query.source === "string" ? req.query.source : null,
    };
    deps.log(`[event-stream] open ${JSON.stringify({ ...stream, remote: req.socket.remoteAddress ?? null, userAgent: req.get("user-agent") ?? null })}`);
    deps.addClient({ id: clientId, res });

    let heartbeats = 0;
    let backedUpHeartbeats = 0;
    const heartbeat = setInterval(() => {
      heartbeats += 1;
      if (!res.write(HEARTBEAT)) backedUpHeartbeats += 1;
    }, deps.heartbeatMs);

    req.on("close", () => {
      clearInterval(heartbeat);
      deps.removeClient(clientId);
      deps.log(`[event-stream] close ${JSON.stringify({ ...stream, durationMs: Date.now() - openedAt, heartbeats, backedUpHeartbeats })}`);
    });
  });

  return router;
}
