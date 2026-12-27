import type { TelemetryDetail } from "./telemetry";

const MESSAGE_TYPE = "crc-terminal-telemetry";

function isTelemetryDetail(value: unknown): value is TelemetryDetail {
  if (typeof value !== "object" || value === null || Array.isArray(value)) return false;
  return Object.values(value).every(
    (v) => v === null || typeof v === "string" || typeof v === "number" || typeof v === "boolean",
  );
}

export function parseTerminalTelemetry(
  message: Pick<MessageEvent, "origin" | "source" | "data">,
  terminalOrigin: string,
  terminalWindow: unknown,
): { type: string; detail: TelemetryDetail } | null {
  if (message.origin !== terminalOrigin || message.source !== terminalWindow) return null;
  if (typeof message.data !== "object" || message.data === null) return null;
  const { type, event, detail } = message.data as Record<string, unknown>;
  if (type !== MESSAGE_TYPE || typeof event !== "string" || !isTelemetryDetail(detail)) return null;
  return { type: `terminal-${event}`, detail };
}
