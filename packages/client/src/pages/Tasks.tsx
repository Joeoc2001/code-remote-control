import { useState, useEffect, useCallback, useMemo } from "react";
import { useSearchParams } from "react-router-dom";
import type { Task } from "../types";
import { fetchTasks, subscribeToEvents, deleteMergedTasks } from "../api";
import Header from "../components/Header";
import TaskCard from "../components/TaskCard";
import NewTaskModal from "../components/NewTaskModal";
import ConfirmDeleteModal from "../components/ConfirmDeleteModal";
import Footer from "../components/Footer";
import { arrangeTasks, releasePositions, taskRepos } from "../components/taskOrder";

export default function Tasks() {
  const [tasks, setTasks] = useState<Task[]>([]);
  const [showModal, setShowModal] = useState(false);
  const [showDeleteMergedModal, setShowDeleteMergedModal] = useState(false);
  const [loading, setLoading] = useState(true);
  const [error, setError] = useState<string | null>(null);
  const [connected, setConnected] = useState(true);
  const [searchParams, setSearchParams] = useSearchParams();
  const repos = useMemo(() => taskRepos(tasks), [tasks]);
  const selectedRepoKey = searchParams.get("repo");
  const selectedRepo = repos.find((repo) => repo.key === selectedRepoKey) ?? null;
  const { releaseCandidates, others } = useMemo(() => arrangeTasks(tasks, selectedRepo), [tasks, selectedRepo]);
  const positions = useMemo(() => releasePositions(tasks), [tasks]);

  const selectRepo = (key: string) => {
    setSearchParams(key === "" ? {} : { repo: key }, { replace: true });
  };

  const loadTasks = useCallback(async () => {
    try {
      const data = await fetchTasks();
      setTasks(data);
      setError(null);
    } catch (err) {
      console.error("Failed to load tasks:", err);
      setError("Failed to load tasks");
    } finally {
      setLoading(false);
    }
  }, []);

  useEffect(() => {
    loadTasks();
  }, [loadTasks]);

  const upsertTask = useCallback((updated: Task) => {
    setTasks((prev) => {
      const index = prev.findIndex((t) => t.id === updated.id);
      if (index >= 0) {
        const next = [...prev];
        next[index] = updated;
        return next;
      }
      return [updated, ...prev];
    });
  }, []);

  const removeTask = useCallback((removedId: string) => {
    setTasks((prev) => prev.filter((t) => t.id !== removedId));
  }, []);

  useEffect(() => {
    const unsubscribe = subscribeToEvents({
      onTaskUpdated: upsertTask,
      onTaskRemoved: removeTask,
      onReconnect: loadTasks,
      onConnectionError: setConnected,
    });
    return unsubscribe;
  }, [loadTasks, upsertTask, removeTask]);

  const handleTasksCreated = useCallback((createdTasks: Task[]) => {
    setTasks((prev) => {
      const existingIds = new Set(prev.map((task) => task.id));
      const newTasks = createdTasks.filter((task) => !existingIds.has(task.id));
      if (newTasks.length === 0) return prev;
      return [...newTasks, ...prev];
    });
  }, []);

  const closeModal = useCallback(() => setShowModal(false), []);

  return (
    <div className="min-h-screen bg-slate-950 text-slate-100">
      <Header
        actions={
          <>
            <button
              onClick={() => setShowDeleteMergedModal(true)}
              className="px-3.5 py-2 bg-slate-800 hover:bg-slate-700 text-rose-200 rounded-lg text-sm font-medium transition-colors border border-slate-700"
            >
              Delete Merged
            </button>
            <button
              onClick={() => setShowModal(true)}
              className="px-3.5 py-2 bg-slate-700 hover:bg-slate-600 text-slate-100 rounded-lg text-sm font-semibold transition-colors border border-slate-600"
            >
              New Task
            </button>
          </>
        }
      />
      {!connected && (
        <div className="bg-amber-900/40 border-b border-amber-700/60 px-4 py-2 text-center text-amber-200 text-sm">
          Connection lost — reconnecting...
        </div>
      )}
      <main className="max-w-7xl mx-auto px-4 py-8">
        {loading ? (
          <div className="flex justify-center py-20">
            <div className="animate-spin h-8 w-8 border-2 border-slate-500 border-t-transparent rounded-full" />
          </div>
        ) : error ? (
          <div className="text-center py-20">
            <p className="text-rose-300 text-lg">{error}</p>
            <button
              onClick={loadTasks}
              className="mt-4 px-4 py-2 text-sm text-slate-300 hover:text-white border border-slate-700 rounded-lg transition-colors"
            >
              Retry
            </button>
          </div>
        ) : tasks.length === 0 ? (
          <div className="text-center py-24 rounded-2xl border border-slate-800 bg-slate-900/50 text-slate-400">
            <p className="text-lg text-slate-200">No tasks yet</p>
            <p className="mt-2 text-sm">
              Click "New Task" to shepherd a work item from issue to merged PR/MR.
            </p>
          </div>
        ) : (
          <>
            <div className="mb-6 flex flex-wrap items-center gap-3">
              <label htmlFor="task-repo-filter" className="text-sm text-slate-400">
                Repository
              </label>
              <select
                id="task-repo-filter"
                value={selectedRepo?.key ?? ""}
                onChange={(event) => selectRepo(event.target.value)}
                className="min-w-0 max-w-full rounded-lg border border-slate-700 bg-slate-900 px-3 py-2 text-sm text-slate-100"
              >
                <option value="">All repositories</option>
                {repos.map((repo) => (
                  <option key={repo.key} value={repo.key}>
                    {repo.repoFullName} ({repo.repoSource === "gitlab" ? "GitLab" : "GitHub"})
                  </option>
                ))}
              </select>
            </div>
            {releaseCandidates.length > 0 && (
              <section aria-labelledby="release-candidates-heading" className="mb-8">
                <h2 id="release-candidates-heading" className="text-sm font-semibold uppercase tracking-wide text-teal-300">
                  Release candidates
                </h2>
                <p className="mt-1 text-sm text-slate-400">
                  Stacked in release order: each PR/MR builds on the one before it, and they merge into the main
                  branch from the top of this list down.
                </p>
                <ol data-testid="release-candidate-stack" className="mt-4 flex flex-col gap-3">
                  {releaseCandidates.map((task, index) => (
                    <li key={task.id} className="flex items-stretch gap-3">
                      <div className="flex w-8 shrink-0 flex-col items-center">
                        <span className="flex h-8 w-8 items-center justify-center rounded-full border border-teal-800/80 bg-teal-500/10 text-sm font-semibold text-teal-300">
                          {index + 1}
                        </span>
                        {index < releaseCandidates.length - 1 && <span className="mt-1 w-px flex-1 bg-teal-800/60" />}
                      </div>
                      <div className="min-w-0 flex-1">
                        <TaskCard
                          task={task}
                          releasePosition={index + 1}
                          onChanged={upsertTask}
                          onRemoved={removeTask}
                        />
                      </div>
                    </li>
                  ))}
                </ol>
              </section>
            )}
            <div className="grid grid-cols-1 md:grid-cols-2 lg:grid-cols-3 gap-5">
              {others.map((task) => (
                <TaskCard
                  key={task.id}
                  task={task}
                  releasePosition={positions.get(task.id)}
                  onChanged={upsertTask}
                  onRemoved={removeTask}
                />
              ))}
            </div>
          </>
        )}
      </main>
      {showModal && (
        <NewTaskModal onClose={closeModal} onCreated={handleTasksCreated} />
      )}
      {showDeleteMergedModal && (
        <ConfirmDeleteModal
          title="Delete Merged Tasks"
          message="This will delete all merged tasks. This action cannot be undone."
          confirmLabel="Delete Merged"
          onConfirm={deleteMergedTasks}
          onClose={() => setShowDeleteMergedModal(false)}
          onDeleted={() => {
            setShowDeleteMergedModal(false);
            void loadTasks();
          }}
        />
      )}
      <Footer />
    </div>
  );
}
