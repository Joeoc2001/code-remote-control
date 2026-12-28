import { useCallback, useEffect, useState } from "react";
import { useLocation } from "react-router-dom";
import type { ConfigSummary, ConfigTemplate, WatchedRepo } from "../types";
import { TASK_STEPS } from "../types";
import {
  createWatchedRepo,
  deleteWatchedRepo,
  fetchConfigs,
  fetchConfigTemplates,
  fetchGitHubRepos,
  fetchGitLabRepos,
  fetchWatchedRepos,
  updateWatchedRepo,
} from "../api";
import { subscribeToEvents } from "../realtime";
import ConnectionBanner from "../components/ConnectionBanner";
import Header from "../components/Header";
import Footer from "../components/Footer";
import RepoPicker, { type RepoEntry } from "../components/RepoPicker";
import ConfigTemplatePicker, {
  configChoice,
  configPickerFor,
  defaultConfigPicker,
  EMPTY_CONFIG_PICKER,
} from "../components/ConfigTemplatePicker";
import ConfirmDeleteModal from "../components/ConfirmDeleteModal";
import { describeConfig } from "../components/configDescription";

const BUTTON_CLASS =
  "px-2.5 py-1 text-xs text-slate-300 hover:text-slate-100 border border-slate-700 hover:bg-slate-800 rounded-md transition-colors disabled:opacity-50";

function upsertWatch(watches: WatchedRepo[], watch: WatchedRepo): WatchedRepo[] {
  return watches.some((candidate) => candidate.id === watch.id)
    ? watches.map((candidate) => (candidate.id === watch.id ? watch : candidate))
    : [...watches, watch];
}

function describePending(watch: WatchedRepo): string | null {
  const pending = Object.entries(watch.pendingSince);
  if (pending.length === 0) return null;
  const prefix = watch.repoSource === "gitlab" ? "!" : "#";
  return pending.map(([id, since]) => `${prefix}${id} (since ${new Date(since).toLocaleString()})`).join(", ");
}

interface WatchedRepoRowProps {
  watch: WatchedRepo;
  configs: ConfigSummary[];
  templates: ConfigTemplate[];
  highlighted: boolean;
  onChanged: (watch: WatchedRepo) => void;
  onDelete: (watch: WatchedRepo) => void;
}

function WatchedRepoRow({ watch, configs, templates, highlighted, onChanged, onDelete }: WatchedRepoRowProps) {
  const storedConfigKey = JSON.stringify(watch.configByStep);
  const availableConfigKey = JSON.stringify([templates, configs.map((config) => config.name)]);
  const [picker, setPicker] = useState(() => configPickerFor(watch.configByStep, templates, configs));
  const [busy, setBusy] = useState(false);
  const [actionError, setActionError] = useState<string | null>(null);

  useEffect(() => {
    setPicker(configPickerFor(watch.configByStep, templates, configs));
  }, [storedConfigKey, availableConfigKey]);

  const choice = configChoice(picker, TASK_STEPS);
  const pending = describePending(watch);

  const save = async (patch: Parameters<typeof updateWatchedRepo>[1]) => {
    setBusy(true);
    setActionError(null);
    try {
      onChanged(await updateWatchedRepo(watch.id, patch));
    } catch (err) {
      setActionError(err instanceof Error ? err.message : String(err));
    } finally {
      setBusy(false);
    }
  };

  return (
    <article
      id={watch.id}
      aria-label={watch.repoFullName}
      className={`rounded-xl border bg-slate-900/70 p-4 flex flex-col gap-3 ${
        highlighted ? "border-indigo-500" : "border-slate-800/80"
      }`}
    >
      <div className="flex items-start justify-between gap-3">
        <h2 className="min-w-0 break-words text-sm font-semibold text-slate-100">
          <span className="mr-2 text-[10px] font-semibold uppercase px-1.5 py-0.5 rounded bg-slate-700 text-slate-300">
            {watch.repoSource === "gitlab" ? "GL" : "GH"}
          </span>
          {watch.repoFullName}
        </h2>
        <label className="flex shrink-0 items-center gap-2 text-xs text-slate-300 cursor-pointer">
          <input
            type="checkbox"
            role="switch"
            checked={watch.paused}
            disabled={busy}
            onChange={() => save({ paused: !watch.paused })}
            className="accent-indigo-500"
          />
          Paused
        </label>
      </div>

      <dl className="grid grid-cols-[auto_1fr] gap-x-3 gap-y-1 text-xs">
        <dt className="text-slate-500">Configuration</dt>
        <dd className="text-slate-300 break-words" data-testid="stored-config">
          {describeConfig(watch.configByStep)}
        </dd>
        <dt className="text-slate-500">Last checked</dt>
        <dd className="text-slate-300">
          {watch.lastCheckedAt ? new Date(watch.lastCheckedAt).toLocaleString() : "Never"}
        </dd>
        {pending && (
          <>
            <dt className="text-slate-500">Waiting</dt>
            <dd
              className="text-slate-300 break-words"
              data-testid="pending"
              title="A task starts once the PR/MR has settled and no existing task could turn out to own it"
            >
              {pending}
            </dd>
          </>
        )}
      </dl>

      {watch.paused && (
        <p className="text-xs text-slate-400">PRs/MRs opened while paused get a task when you unpause.</p>
      )}
      {watch.error && (
        <p className="text-xs text-rose-300 bg-rose-900/20 border border-rose-800 rounded-lg px-2.5 py-1.5 break-words">
          {watch.error}
        </p>
      )}
      {actionError && (
        <p
          role="alert"
          className="text-xs text-rose-300 bg-rose-900/20 border border-rose-800 rounded-lg px-2.5 py-1.5 break-words"
        >
          {actionError}
        </p>
      )}

      <details>
        <summary className="cursor-pointer text-xs text-slate-400 hover:text-slate-200">Edit configuration</summary>
        <div className="mt-2 space-y-2">
          <ConfigTemplatePicker
            configs={configs}
            templates={templates}
            steps={TASK_STEPS}
            value={picker}
            onChange={setPicker}
          />
          <button type="button" onClick={() => choice && save(choice)} disabled={busy || !choice} className={BUTTON_CLASS}>
            Save configuration
          </button>
        </div>
      </details>

      <div>
        <button
          type="button"
          onClick={() => onDelete(watch)}
          disabled={busy}
          className="px-2.5 py-1 text-xs text-rose-300 hover:text-rose-100 border border-rose-900/80 hover:bg-rose-500/20 rounded-md transition-colors disabled:opacity-50"
        >
          Stop watching
        </button>
      </div>
    </article>
  );
}

export default function WatchedRepos() {
  const { hash } = useLocation();
  const highlightedId = hash ? decodeURIComponent(hash.slice(1)) : null;
  const [watches, setWatches] = useState<WatchedRepo[]>([]);
  const [configs, setConfigs] = useState<ConfigSummary[]>([]);
  const [templates, setTemplates] = useState<ConfigTemplate[]>([]);
  const [repos, setRepos] = useState<RepoEntry[]>([]);
  const [gitlabConfigured, setGitlabConfigured] = useState(false);
  const [selectedRepo, setSelectedRepo] = useState<RepoEntry | null>(null);
  const [picker, setPicker] = useState(EMPTY_CONFIG_PICKER);
  const [adding, setAdding] = useState(false);
  const [addError, setAddError] = useState<string | null>(null);
  const [deleting, setDeleting] = useState<WatchedRepo | null>(null);
  const [loading, setLoading] = useState(true);
  const [error, setError] = useState<string | null>(null);

  const load = useCallback(async () => {
    try {
      const [watchData, configData, templateData, githubRepos, gitlabData] = await Promise.all([
        fetchWatchedRepos(),
        fetchConfigs(),
        fetchConfigTemplates(),
        fetchGitHubRepos(),
        fetchGitLabRepos(),
      ]);
      setWatches(watchData);
      setConfigs(configData);
      setTemplates(templateData);
      setPicker((current) => (current.selection === "" ? defaultConfigPicker(templateData, configData) : current));
      setGitlabConfigured(gitlabData.configured);
      setRepos([
        ...githubRepos.map((r) => ({ fullName: r.fullName, description: r.description, source: "github" as const })),
        ...gitlabData.repos.map((r) => ({ fullName: r.fullName, description: r.description, source: "gitlab" as const })),
      ]);
      setError(null);
    } catch (err) {
      console.error("Failed to load watched repositories:", err);
      setError("Failed to load watched repositories");
    } finally {
      setLoading(false);
    }
  }, []);

  useEffect(() => {
    load();
  }, [load]);

  const upsert = useCallback((watch: WatchedRepo) => setWatches((prev) => upsertWatch(prev, watch)), []);
  const remove = useCallback((id: string) => setWatches((prev) => prev.filter((watch) => watch.id !== id)), []);

  useEffect(
    () =>
      subscribeToEvents({
        onWatchedRepoUpdated: upsert,
        onWatchedRepoRemoved: remove,
        onReconnect: load,
      }),
    [load, upsert, remove],
  );

  useEffect(() => {
    if (!loading && highlightedId) document.getElementById(highlightedId)?.scrollIntoView({ block: "center" });
  }, [loading, highlightedId]);

  const choice = configChoice(picker, TASK_STEPS);
  const alreadyWatched =
    selectedRepo !== null &&
    watches.some((watch) => watch.repoSource === selectedRepo.source && watch.repoFullName === selectedRepo.fullName);

  const handleAdd = async () => {
    if (!selectedRepo || !choice) return;
    setAdding(true);
    setAddError(null);
    try {
      upsert(await createWatchedRepo({ repoFullName: selectedRepo.fullName, repoSource: selectedRepo.source, ...choice }));
      setSelectedRepo(null);
    } catch (err) {
      setAddError(err instanceof Error ? err.message : String(err));
    } finally {
      setAdding(false);
    }
  };

  const sortedWatches = [...watches].sort((a, b) => a.repoFullName.localeCompare(b.repoFullName));

  return (
    <div className="min-h-screen bg-slate-950 text-slate-100">
      <Header />
      <ConnectionBanner />
      <main className="max-w-7xl mx-auto px-4 py-8 space-y-6">
        {loading ? (
          <div className="flex justify-center py-20">
            <div className="animate-spin h-8 w-8 border-2 border-slate-500 border-t-transparent rounded-full" />
          </div>
        ) : error ? (
          <div className="text-center py-20">
            <p className="text-rose-300 text-lg">{error}</p>
            <button
              onClick={load}
              className="mt-4 px-4 py-2 text-sm text-slate-300 hover:text-white border border-slate-700 rounded-lg transition-colors"
            >
              Retry
            </button>
          </div>
        ) : (
          <>
            <section
              aria-label="Watch a repository"
              className="rounded-2xl border border-slate-800 bg-slate-900/50 p-4 space-y-3"
            >
              <p className="text-sm text-slate-400">
                Every PR/MR opened in a watched repository from now on gets its own task, unless a task already holds it.
                PRs/MRs from forks are skipped.
              </p>
              <RepoPicker
                repos={repos}
                gitlabConfigured={gitlabConfigured}
                selectedRepo={selectedRepo}
                onSelect={setSelectedRepo}
              />
              <ConfigTemplatePicker
                configs={configs}
                templates={templates}
                steps={TASK_STEPS}
                value={picker}
                onChange={setPicker}
              />
              {addError && (
                <p role="alert" className="text-xs text-rose-300 break-words">
                  {addError}
                </p>
              )}
              <div className="flex items-center justify-end gap-3">
                {alreadyWatched && <p className="text-xs text-slate-400">This repository is already watched.</p>}
                <button
                  type="button"
                  onClick={handleAdd}
                  disabled={adding || !selectedRepo || !choice || alreadyWatched}
                  className="px-3 py-1.5 bg-indigo-600 hover:bg-indigo-500 text-white rounded-lg text-xs font-medium transition-colors disabled:opacity-50 disabled:cursor-not-allowed"
                >
                  Watch repository
                </button>
              </div>
            </section>

            {sortedWatches.length === 0 ? (
              <div className="text-center py-24 rounded-2xl border border-slate-800 bg-slate-900/50 text-slate-400">
                <p className="text-lg text-slate-200">No watched repositories yet</p>
                <p className="mt-2 text-sm">Pick a repository and a configuration above.</p>
              </div>
            ) : (
              <div className="grid grid-cols-1 lg:grid-cols-2 gap-4">
                {sortedWatches.map((watch) => (
                  <WatchedRepoRow
                    key={watch.id}
                    watch={watch}
                    configs={configs}
                    templates={templates}
                    highlighted={watch.id === highlightedId}
                    onChanged={upsert}
                    onDelete={setDeleting}
                  />
                ))}
              </div>
            )}
          </>
        )}
      </main>
      <Footer />
      {deleting && (
        <ConfirmDeleteModal
          title="Stop watching repository"
          message={`Stop watching ${deleting.repoFullName}? Tasks it already started are kept.`}
          confirmLabel="Stop watching"
          onConfirm={() => deleteWatchedRepo(deleting.id)}
          onClose={() => setDeleting(null)}
          onDeleted={() => {
            remove(deleting.id);
            setDeleting(null);
          }}
        />
      )}
    </div>
  );
}
