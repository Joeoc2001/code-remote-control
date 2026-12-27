import { appendFileSync, mkdirSync, readFileSync, renameSync, statSync, truncateSync, writeFileSync } from "node:fs";
import { join } from "node:path";

export const CLIENT_TELEMETRY_RETAINED = 5000;

export type DetailValue = string | number | boolean | null;

export interface ClientTelemetryRecord {
  receivedAt: number;
  sessionId: string;
  userAgent: string;
  seq: number;
  at: number;
  type: string;
  detail: Record<string, DetailValue>;
}

export function isDetail(value: unknown): value is Record<string, DetailValue> {
  if (typeof value !== "object" || value === null || Array.isArray(value)) return false;
  return Object.values(value).every(
    (v) => v === null || typeof v === "string" || typeof v === "number" || typeof v === "boolean",
  );
}

function isRecord(value: unknown): value is ClientTelemetryRecord {
  if (typeof value !== "object" || value === null) return false;
  const { receivedAt, sessionId, userAgent, seq, at, type, detail } = value as Record<string, unknown>;
  return (
    typeof receivedAt === "number" &&
    typeof sessionId === "string" &&
    typeof userAgent === "string" &&
    typeof seq === "number" &&
    typeof at === "number" &&
    typeof type === "string" &&
    isDetail(detail)
  );
}

function toLines(records: ClientTelemetryRecord[]): string {
  return records.map((record) => `${JSON.stringify(record)}\n`).join("");
}

export class ClientTelemetryStore {
  private readonly path: string;
  private readonly records: ClientTelemetryRecord[] = [];
  private readonly seqsBySession = new Map<string, Set<number>>();
  private storedLines = 0;

  constructor(stateDir: string) {
    mkdirSync(stateDir, { recursive: true });
    this.path = join(stateDir, "client-telemetry.jsonl");
    appendFileSync(this.path, "");

    const completeLines = readFileSync(this.path, "utf-8").split("\n").slice(0, -1);
    this.retain(completeLines.map((line, index) => this.parseLine(line, index + 1)));
    this.compact();
  }

  list(sessionId?: string): ClientTelemetryRecord[] {
    return sessionId === undefined ? [...this.records] : this.records.filter((record) => record.sessionId === sessionId);
  }

  add(records: ClientTelemetryRecord[]): ClientTelemetryRecord[] {
    const batchKeys = new Set<string>();
    const added = records.filter(({ sessionId, seq }) => {
      const key = JSON.stringify([sessionId, seq]);
      if (batchKeys.has(key) || this.seqsBySession.get(sessionId)?.has(seq)) return false;
      batchKeys.add(key);
      return true;
    });
    if (added.length === 0) return added;
    this.append(added);
    this.retain(added);
    if (this.storedLines > 2 * CLIENT_TELEMETRY_RETAINED) this.compact();
    return added;
  }

  private parseLine(line: string, lineNumber: number): ClientTelemetryRecord {
    const parsed: unknown = JSON.parse(line);
    if (!isRecord(parsed)) {
      throw new Error(`Client telemetry file ${this.path} is malformed: line ${lineNumber} is not a telemetry record`);
    }
    return parsed;
  }

  private append(records: ClientTelemetryRecord[]): void {
    const { size } = statSync(this.path);
    try {
      appendFileSync(this.path, toLines(records), "utf-8");
    } catch (err) {
      truncateSync(this.path, size);
      throw err;
    }
    this.storedLines += records.length;
  }

  private retain(records: ClientTelemetryRecord[]): void {
    for (const record of records) {
      this.records.push(record);
      const seqs = this.seqsBySession.get(record.sessionId) ?? new Set();
      this.seqsBySession.set(record.sessionId, seqs.add(record.seq));
    }
    for (const evicted of this.records.splice(0, Math.max(0, this.records.length - CLIENT_TELEMETRY_RETAINED))) {
      const seqs = this.seqsBySession.get(evicted.sessionId);
      seqs?.delete(evicted.seq);
      if (seqs?.size === 0) this.seqsBySession.delete(evicted.sessionId);
    }
  }

  private compact(): void {
    const stagingPath = `${this.path}.${process.pid}.tmp`;
    writeFileSync(stagingPath, toLines(this.records), "utf-8");
    renameSync(stagingPath, this.path);
    this.storedLines = this.records.length;
  }
}
