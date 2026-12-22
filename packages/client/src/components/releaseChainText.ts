import { RELEASE_COOLDOWN_MS, releaseCooldownEndsAt, releaseStateOf } from "../types";
import type { ReleaseChainStatus, Task } from "../types";

export const RELEASE_COOLDOWN_MINUTES = Math.round(RELEASE_COOLDOWN_MS / 60_000);

export function formatClockTime(time: string | number): string {
  return new Date(time).toLocaleTimeString([], { hour: "2-digit", minute: "2-digit", hourCycle: "h23" });
}

export function sliceName(sliceSize: number): string {
  return sliceSize === 1 ? "#1" : `#1–#${sliceSize}`;
}

function listed(members: string[]): string {
  return members.length === 1 ? members[0] : `${members.slice(0, -1).join(", ")} and ${members.at(-1)}`;
}

export function releaseChainText(status: ReleaseChainStatus, positions: Map<string, number>): string {
  switch (status.kind) {
    case "releasing":
      return "Releasing…";
    case "nothing_releasable":
      return "Nothing to release: #1 is not approved and ready";
    case "waiting_for_terminal":
      return `${sliceName(status.sliceSize)} held: waiting for ${listed(status.taskIds.map((id) => `#${positions.get(id)}`))} to settle`;
    case "cooling_down":
      return `${sliceName(status.sliceSize)} ${status.sliceSize === 1 ? "releases" : "release together"} at ${formatClockTime(status.readyAt)} (${RELEASE_COOLDOWN_MINUTES} minute cooldown after the latest approval)`;
    case "ready":
      return `${sliceName(status.sliceSize)} ${status.sliceSize === 1 ? "releases" : "release together"} on the next check`;
  }
}

export function releaseThresholdText(sliceSize: number, stackSize: number, releasing: boolean): string {
  if (sliceSize === 0) return "Nothing is releasable yet: a release starts from #1";
  const verb = releasing ? "Releasing now" : "Released together";
  return `${verb}: ${sliceName(sliceSize)} above this line${sliceSize < stackSize ? " · held below" : ""}`;
}

export function releaseNowConfirmation(sliceSize: number, stackSize: number): string {
  const merged = sliceSize === 1 ? "release candidate #1" : `release candidates ${sliceName(sliceSize)}`;
  const left = stackSize - sliceSize;
  const rest = left === 0 ? "" : ` The ${left === 1 ? "task" : `${left} tasks`} below the line stay${left === 1 ? "s" : ""} in the pool.`;
  return `Merge ${merged} into the main branch now, without waiting for the cooldown or for the other tasks to settle?${rest}`;
}

export function taskCooldownText(
  task: Pick<Task, "phase" | "approval" | "activeContainerId" | "releaseCandidate">,
  now: Date,
): string {
  if (task.releaseCandidate?.releasing) return "It is releasing now.";
  switch (releaseStateOf(task)) {
    case "failed":
      return "It has failed, so it and everything stacked on it stay out of the next release until it is retried or removed.";
    case "paused":
      return "It is paused, so it and everything stacked on it stay out of the next release until it is resumed or removed.";
    case "awaiting_approval":
      return "It needs approval again, so it and everything stacked on it stay out of the next release.";
    case "blocked":
      return "It is blocked behind a failed or paused task earlier in the chain, so it is not part of the next release.";
    case "pending":
      return "It is still being worked on, so it is not part of the next release and holds the automatic release until it settles.";
    case "releasable": {
      const endsAt = releaseCooldownEndsAt(task.approval!);
      return `It is ready: it releases once every task below it in the chain is ready too. Its own ${RELEASE_COOLDOWN_MINUTES} minute cooldown ${now.getTime() < endsAt ? "ends" : "ended"} at ${formatClockTime(endsAt)}.`;
    }
  }
}
