import type { InstanceState, InstanceStatus, PendingTask } from "../types";

interface InstanceStatusBadgeProps {
  instanceStatus: InstanceStatus | null;
}

const VARIANTS: Record<InstanceState, { label: string; idle: string; pill: string; dot: string }> = {
  working: {
    label: "Working",
    idle: "The agent is working",
    pill: "border-sky-800/80 bg-sky-500/10 text-sky-300",
    dot: "bg-sky-300 animate-pulse",
  },
  waiting: {
    label: "Waiting",
    idle: "The agent is waiting for your input",
    pill: "border-amber-800/80 bg-amber-500/10 text-amber-300",
    dot: "bg-amber-300 animate-pulse",
  },
  "awaiting-background": {
    label: "Waiting on background tasks",
    idle: "The agent is waiting on background tasks",
    pill: "border-violet-800/80 bg-violet-500/10 text-violet-300",
    dot: "bg-violet-300 animate-pulse",
  },
  finished: {
    label: "Finished",
    idle: "The agent has finished",
    pill: "border-emerald-800/80 bg-emerald-500/10 text-emerald-300",
    dot: "bg-emerald-300",
  },
};

function isShellLike(task: PendingTask): boolean {
  return task.kind === "shell" || task.kind === "monitor";
}

function backgroundLabel(pendingTasks: PendingTask[]): string {
  if (pendingTasks.length === 0) return VARIANTS["awaiting-background"].label;
  if (pendingTasks.every(isShellLike)) return "Waiting on shells";
  if (!pendingTasks.some(isShellLike)) return "Waiting on agents";
  return VARIANTS["awaiting-background"].label;
}

export default function InstanceStatusBadge({ instanceStatus }: InstanceStatusBadgeProps) {
  if (!instanceStatus) {
    return null;
  }

  const variant = VARIANTS[instanceStatus.state];
  const pendingTasks = instanceStatus.pendingTasks ?? [];
  const label = instanceStatus.state === "awaiting-background" ? backgroundLabel(pendingTasks) : variant.label;
  const since = instanceStatus.state === "waiting" ? "Waiting for your input since" : `${label} since`;
  const pending = pendingTasks.length ? ` (${pendingTasks.map((task) => task.label).join("; ")})` : "";
  const title = instanceStatus.updatedAt
    ? `${since} ${new Date(instanceStatus.updatedAt).toLocaleString()}${pending}`
    : `${variant.idle}${pending}`;

  return (
    <span
      title={title}
      className={`inline-flex items-center gap-1.5 rounded-full border px-2 py-0.5 text-[10px] font-medium uppercase tracking-wide ${variant.pill}`}
    >
      <span className={`inline-block h-1.5 w-1.5 rounded-full ${variant.dot}`} />
      {label}
    </span>
  );
}
