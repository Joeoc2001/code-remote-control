import { useState } from "react";
import { Link, useNavigate } from "react-router-dom";
import type { Task } from "../types";
import { deleteTask, updateTask } from "../api";
import ApprovedCheck from "./ApprovedCheck";
import TaskPhaseBadge from "./TaskPhaseBadge";
import QuickPromptBadge from "./QuickPromptBadge";
import WatchedRepoBadge from "./WatchedRepoBadge";
import ReleaseCandidateBadge from "./ReleaseCandidateBadge";
import ReleaseStateBadge from "./ReleaseStateBadge";
import ReviewRequestBadge from "./ReviewRequestBadge";
import WorkItemBadge from "./WorkItemBadge";
import { TASK_STEP_LABELS } from "./taskStepLabels";
import { taskTitle } from "./taskTitle";
import { taskWorkItemBadge } from "./taskWorkItemBadge";

interface TaskCardProps {
  task: Task;
  releasePosition?: number;
  onChanged: (task: Task) => void;
  onRemoved: (id: string) => void;
}

export default function TaskCard({ task, releasePosition, onChanged, onRemoved }: TaskCardProps) {
  const [busy, setBusy] = useState(false);
  const navigate = useNavigate();

  const reviewRequestState = task.phase === "merged" || task.phase === "checking_closure" ? "merged" : "open";
  const workItemBadge = taskWorkItemBadge(task);

  const runAction = async (action: () => Promise<void>) => {
    setBusy(true);
    try {
      await action();
    } catch (err) {
      console.error("Task action failed:", err);
    } finally {
      setBusy(false);
    }
  };

  const handlePause = () =>
    runAction(async () => {
      onChanged(await updateTask(task.id, { phase: "paused" }));
    });

  const handleResume = () =>
    runAction(async () => {
      onChanged(await updateTask(task.id, { phase: "resume" }));
    });

  const handleDiscardAndRetry = () =>
    runAction(async () => {
      onChanged(await updateTask(task.id, { phase: "resume", discardContainer: true }));
    });

  const handleRemoveFromRelease = () =>
    runAction(async () => {
      if (!confirm(`Remove "${taskTitle(task)}" from the release candidates? Its approval is withdrawn and its PR/MR goes back onto the main branch.`)) return;
      onChanged(await updateTask(task.id, { releaseCandidate: "remove" }));
    });

  const handleDelete = () =>
    runAction(async () => {
      if (!confirm(`Delete task "${taskTitle(task)}"?`)) return;
      await deleteTask(task.id);
      onRemoved(task.id);
    });

  const canPause = task.phase !== "merged" && task.phase !== "failed" && task.phase !== "paused";
  const canResume = task.phase === "paused";
  const canRetry = task.phase === "failed";
  const hasHeldContainer = task.phase === "failed" && task.activeContainerId !== null;

  const actionButtonClass =
    "px-2.5 py-1 text-xs text-slate-300 hover:text-slate-100 border border-slate-700 hover:bg-slate-800 rounded-md transition-colors disabled:opacity-50";

  return (
    <article
      role="link"
      tabIndex={0}
      onClick={() => navigate(`/tasks/${task.id}`)}
      onKeyDown={(event) => {
        if (event.key === "Enter" || event.key === " ") {
          event.preventDefault();
          navigate(`/tasks/${task.id}`);
        }
      }}
      className="relative cursor-pointer rounded-2xl border border-slate-800/80 bg-slate-900/70 p-5 shadow-[0_18px_45px_-28px_rgba(0,0,0,0.9)] backdrop-blur-sm flex flex-col gap-3 transition-colors hover:border-slate-600/80"
    >
      <div className="min-w-0">
        <div className="flex items-center gap-2">
          <h3 className="min-w-0 text-slate-100 font-semibold truncate" title={taskTitle(task)}>
            {taskTitle(task)}
          </h3>
          <ApprovedCheck task={task} />
        </div>
        <p className="text-slate-400 text-sm mt-1 truncate" title={task.repoFullName}>
          {task.repoFullName}
        </p>
      </div>

      <div className="flex flex-wrap items-center gap-2">
        <TaskPhaseBadge phase={task.phase} />
        {task.releaseCandidate && <ReleaseCandidateBadge position={releasePosition} />}
        <ReleaseStateBadge task={task} />
        {task.quickPromptId && <QuickPromptBadge quickPromptId={task.quickPromptId} />}
        {task.watchedRepoId && <WatchedRepoBadge watchedRepoId={task.watchedRepoId} />}
        {task.completedStages.length > 0 && (
          <span className="inline-flex items-center rounded-full border border-slate-700/80 bg-slate-800/60 px-2 py-0.5 text-[10px] font-medium uppercase tracking-wide text-slate-300">
            Stage {task.completedStages.length + 1}
          </span>
        )}
        {task.activeStep && (
          <span className="inline-flex items-center rounded-full border border-slate-700/80 bg-slate-800/60 px-2 py-0.5 text-[10px] font-medium uppercase tracking-wide text-slate-300">
            {TASK_STEP_LABELS[task.activeStep]}
          </span>
        )}
        {workItemBadge && <WorkItemBadge {...workItemBadge} />}
        {task.reviewRequest && (
          <ReviewRequestBadge url={task.reviewRequest.url} id={task.reviewRequest.id} state={reviewRequestState} />
        )}
      </div>

      {task.error && (
        <p className="text-xs text-rose-300 bg-rose-900/20 border border-rose-800 rounded-lg px-2.5 py-1.5 break-words">
          {task.error}
        </p>
      )}

      <div className="flex flex-wrap items-center gap-2" onClick={(event) => event.stopPropagation()}>
        {task.activeContainerId && (
          <Link to={`/view/${task.activeContainerId}`} className={actionButtonClass}>
            Terminal
          </Link>
        )}
        {canPause && (
          <button onClick={handlePause} disabled={busy} className={actionButtonClass}>
            Pause
          </button>
        )}
        {canResume && (
          <button onClick={handleResume} disabled={busy} className={actionButtonClass}>
            Resume
          </button>
        )}
        {canRetry && (
          <button onClick={handleResume} disabled={busy} className={actionButtonClass}>
            {hasHeldContainer ? "Retry with same agent" : "Retry"}
          </button>
        )}
        {hasHeldContainer && (
          <button onClick={handleDiscardAndRetry} disabled={busy} className={actionButtonClass}>
            Discard &amp; retry
          </button>
        )}
        {task.releaseCandidate && (
          <button onClick={handleRemoveFromRelease} disabled={busy} className={actionButtonClass}>
            Remove from release
          </button>
        )}
        <button
          onClick={handleDelete}
          disabled={busy}
          className="px-2.5 py-1 text-xs text-rose-300 hover:text-rose-100 border border-rose-900/80 hover:bg-rose-500/20 rounded-md transition-colors disabled:opacity-50"
        >
          Delete
        </button>
      </div>
    </article>
  );
}
