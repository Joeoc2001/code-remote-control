export const RELOAD_INTERVAL_MS = 60000;
const LAST_RELOAD_KEY = "crc-event-stream-reloaded-at";

export function claimReload(storage: Pick<Storage, "getItem" | "setItem">, now: number): boolean {
  const lastReloadAt = storage.getItem(LAST_RELOAD_KEY);
  if (lastReloadAt !== null && now - Number(lastReloadAt) < RELOAD_INTERVAL_MS) return false;
  storage.setItem(LAST_RELOAD_KEY, String(now));
  return true;
}
