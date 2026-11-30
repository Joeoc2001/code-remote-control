import { RELEASE_COOLDOWN_MS, releaseCooldownEndsAt } from "../types";
import type { ReleaseChainStatus, Task } from "../types";

export const RELEASE_COOLDOWN_MINUTES = Math.round(RELEASE_COOLDOWN_MS / 60_000);

export function formatClockTime(time: string | number): string {
  return new Date(time).toLocaleTimeString([], { hour: "2-digit", minute: "2-digit", hourCycle: "h23" });
}

export function releaseChainText(status: ReleaseChainStatus, positions: Map<string, number>): string {
  switch (status.kind) {
    case "releasing":
      return "Releasing…";
    case "cooling_down":
      return `Releases together at ${formatClockTime(status.readyAt)} (${RELEASE_COOLDOWN_MINUTES} minute cooldown after the latest approval)`;
    case "needs_approval": {
      const members = status.taskIds.map((id) => `#${positions.get(id)}`);
      const named = members.length === 1 ? members[0] : `${members.slice(0, -1).join(", ")} and ${members.at(-1)}`;
      return `Held: ${named} ${members.length === 1 ? "needs" : "need"} approval again`;
    }
    case "waiting":
      return "Held until the top of the chain passes";
  }
}

export function taskCooldownText(task: Pick<Task, "approval" | "releaseCandidate">, now: Date): string {
  if (task.releaseCandidate?.releasing) return "Its chain is releasing now.";
  if (task.approval === null) return "It needs approval again before its chain can release.";
  const endsAt = releaseCooldownEndsAt(task.approval);
  return `Its own ${RELEASE_COOLDOWN_MINUTES} minute cooldown ${now.getTime() < endsAt ? "ends" : "ended"} at ${formatClockTime(endsAt)}.`;
}
