import { Router } from "express";

export const CONNECTION_RECORDS_RETAINED = 1000;

export interface ConnectionRecord {
  event: "connect" | "disconnect" | "refused";
  at: string;
  socketId: string | null;
  transport: string | null;
  recovered: boolean | null;
  reason: string | null;
  userAgent: string | null;
}

export class ConnectionLog {
  private readonly records: ConnectionRecord[] = [];

  add(entry: Omit<ConnectionRecord, "at">): void {
    const record = { at: new Date().toISOString(), ...entry };
    this.records.push(record);
    if (this.records.length > CONNECTION_RECORDS_RETAINED) this.records.shift();
    console.log(`[connection] ${JSON.stringify(record)}`);
  }

  recent(): ConnectionRecord[] {
    return [...this.records];
  }
}

export function createConnectionsRouter(connections: ConnectionLog): Router {
  const router = Router();
  router.get("/api/connections", (_req, res) => {
    res.json(connections.recent());
  });
  return router;
}
