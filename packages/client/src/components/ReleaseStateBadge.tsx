import { releaseStateOf } from "../types";
import type { MemberReleaseState, Task } from "../types";

const HELD_STATES: Partial<Record<MemberReleaseState, { label: string; title: string }>> = {
  blocked: {
    label: "Blocked",
    title: "A task earlier in the release-candidate chain has failed or is paused, so this one cannot move until that task is retried, resumed or removed",
  },
  pending: {
    label: "Not settled",
    title: "Still waiting on a task earlier in the chain or on the forge, so it is not part of the next release yet",
  },
};

export default function ReleaseStateBadge({ task }: { task: Task }) {
  if (task.releaseCandidate === null || task.releaseCandidate.releasing !== null) return null;
  if (task.phase !== "waiting_release" && task.phase !== "waiting_approval") return null;
  const state = releaseStateOf(task);
  const held = HELD_STATES[state];
  if (!held) return null;
  return (
    <span
      data-testid="release-state"
      data-state={state}
      title={held.title}
      className="inline-flex items-center rounded-full border border-amber-800/80 bg-amber-500/10 px-2 py-0.5 text-[10px] font-medium uppercase tracking-wide text-amber-300"
    >
      {held.label}
    </span>
  );
}
