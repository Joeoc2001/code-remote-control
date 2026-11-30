import type { Task } from "../types";

const APPROVED_LABEL = "Approved";
const REAPPROVAL_LABEL = "Approved earlier — needs approval again after a material change";

export default function ApprovedCheck({ task }: { task: Pick<Task, "approval" | "releaseCandidate"> }) {
  if (task.releaseCandidate === null) return null;
  const approved = task.approval !== null;
  const label = approved ? APPROVED_LABEL : REAPPROVAL_LABEL;
  return (
    <span
      role="img"
      aria-label={label}
      title={label}
      data-testid="approved-check"
      data-approved={approved}
      className={`inline-flex h-4 w-4 shrink-0 items-center justify-center rounded-full border ${
        approved ? "border-emerald-500 bg-emerald-500 text-slate-950" : "border-amber-400 bg-transparent text-amber-300"
      }`}
    >
      <svg viewBox="0 0 16 16" className="h-2.5 w-2.5" fill="none" stroke="currentColor" strokeWidth="2.5" strokeLinecap="round" strokeLinejoin="round" aria-hidden="true">
        <path d="M3.5 8.5l3 3 6-7" />
      </svg>
    </span>
  );
}
