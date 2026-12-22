import { useCallback, useEffect, useState } from "react";
import type { ConfigSummary, ConfigTemplate, TaskStep } from "../types";
import { TASK_STEPS } from "../types";
import {
  createConfigTemplate,
  deleteConfigTemplate,
  fetchConfigs,
  fetchConfigTemplates,
  updateConfigTemplate,
} from "../api";
import Header from "../components/Header";
import Footer from "../components/Footer";
import { ConfigStepGrid, configOptionLabel } from "../components/ConfigStepPicker";
import { TASK_STEP_LABELS } from "../components/taskStepLabels";

interface TemplateDraft {
  name: string;
  configByStep: Record<TaskStep, string>;
}

function draftFor(configName: string): TemplateDraft {
  return {
    name: "",
    configByStep: Object.fromEntries(TASK_STEPS.map((step) => [step, configName])) as Record<TaskStep, string>,
  };
}

const buttonClass =
  "px-2.5 py-1 text-xs text-slate-300 hover:text-slate-100 border border-slate-700 hover:bg-slate-800 rounded-md transition-colors disabled:opacity-50";

interface TemplateEditorProps {
  configs: ConfigSummary[];
  initial: TemplateDraft;
  submitLabel: string;
  onSubmit: (draft: TemplateDraft) => Promise<void>;
  onCancel?: () => void;
}

function TemplateEditor({ configs, initial, submitLabel, onSubmit, onCancel }: TemplateEditorProps) {
  const [draft, setDraft] = useState(initial);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);

  const submit = async () => {
    setBusy(true);
    setError(null);
    try {
      await onSubmit({ ...draft, name: draft.name.trim() });
    } catch (err) {
      setError(err instanceof Error ? err.message : String(err));
    } finally {
      setBusy(false);
    }
  };

  return (
    <div className="space-y-2">
      <label className="block text-xs text-slate-400">
        Name
        <input
          value={draft.name}
          onChange={(e) => setDraft((prev) => ({ ...prev, name: e.target.value }))}
          className="mt-1 w-full bg-slate-800 border border-slate-700 text-slate-100 rounded-lg px-3 py-2 text-base sm:text-sm"
        />
      </label>
      <ConfigStepGrid
        configs={configs}
        steps={TASK_STEPS}
        configByStep={draft.configByStep}
        fallback={configs[0]?.name ?? ""}
        onChange={(configByStep) =>
          setDraft((prev) => ({ ...prev, configByStep: { ...prev.configByStep, ...configByStep } }))
        }
      />
      {error && (
        <p role="alert" className="text-xs text-rose-300 bg-rose-900/20 border border-rose-800 rounded-lg px-2.5 py-1.5">
          {error}
        </p>
      )}
      <div className="flex justify-end gap-2">
        {onCancel && (
          <button type="button" onClick={onCancel} disabled={busy} className={buttonClass}>
            Cancel
          </button>
        )}
        <button
          type="button"
          onClick={submit}
          disabled={busy || draft.name.trim() === ""}
          className="px-3 py-1.5 bg-indigo-600 hover:bg-indigo-500 text-white rounded-lg text-xs font-medium transition-colors disabled:opacity-50 disabled:cursor-not-allowed"
        >
          {submitLabel}
        </button>
      </div>
    </div>
  );
}

function StepMapping({ template, configs }: { template: ConfigTemplate; configs: ConfigSummary[] }) {
  const labelFor = (name: string) => {
    const config = configs.find((candidate) => candidate.name === name);
    return config ? configOptionLabel(config) : `${name} · missing`;
  };
  return (
    <dl className="grid grid-cols-[auto_1fr] gap-x-3 gap-y-1 text-xs">
      {TASK_STEPS.map((step) => (
        <div key={step} className="contents">
          <dt className="text-slate-500">{TASK_STEP_LABELS[step]}</dt>
          <dd className="text-slate-300 break-words">{labelFor(template.configByStep[step])}</dd>
        </div>
      ))}
    </dl>
  );
}

function BuiltInTemplateCard({ template, configs }: { template: ConfigTemplate; configs: ConfigSummary[] }) {
  return (
    <article aria-label={template.name} className="rounded-xl border border-slate-800/80 bg-slate-900/70 p-4 flex flex-col gap-3">
      <div className="flex items-center justify-between gap-3">
        <h3 className="text-sm font-semibold text-slate-100 break-words min-w-0">{template.name}</h3>
        <span className="shrink-0 text-[10px] uppercase tracking-wide text-slate-300 border border-slate-600 rounded px-1.5 py-0.5">
          Built-in
        </span>
      </div>
      <StepMapping template={template} configs={configs} />
    </article>
  );
}

interface TemplateCardProps {
  template: ConfigTemplate;
  configs: ConfigSummary[];
  onSaved: (template: ConfigTemplate) => void;
  onDeleted: (id: string) => void;
}

function TemplateCard({ template, configs, onSaved, onDeleted }: TemplateCardProps) {
  const [editing, setEditing] = useState(false);
  const [deleteError, setDeleteError] = useState<string | null>(null);

  const handleDelete = async () => {
    if (!confirm(`Delete template "${template.name}"?`)) return;
    setDeleteError(null);
    try {
      await deleteConfigTemplate(template.id);
      onDeleted(template.id);
    } catch (err) {
      setDeleteError(err instanceof Error ? err.message : String(err));
    }
  };

  return (
    <article aria-label={template.name} className="rounded-xl border border-slate-800/80 bg-slate-900/70 p-4 flex flex-col gap-3">
      <div className="flex items-center justify-between gap-3">
        <h3 className="text-sm font-semibold text-slate-100 break-words min-w-0">{template.name}</h3>
        {!editing && (
          <div className="flex shrink-0 gap-2">
            <button type="button" onClick={() => setEditing(true)} className={buttonClass}>
              Edit
            </button>
            <button
              type="button"
              onClick={handleDelete}
              className="px-2.5 py-1 text-xs text-rose-300 hover:text-rose-100 border border-rose-900/80 hover:bg-rose-500/20 rounded-md transition-colors"
            >
              Delete
            </button>
          </div>
        )}
      </div>
      {editing ? (
        <TemplateEditor
          configs={configs}
          initial={{ name: template.name, configByStep: template.configByStep }}
          submitLabel="Save template"
          onCancel={() => setEditing(false)}
          onSubmit={async (draft) => {
            onSaved(await updateConfigTemplate(template.id, draft));
            setEditing(false);
          }}
        />
      ) : (
        <StepMapping template={template} configs={configs} />
      )}
      {deleteError && (
        <p role="alert" className="text-xs text-rose-300 bg-rose-900/20 border border-rose-800 rounded-lg px-2.5 py-1.5">
          {deleteError}
        </p>
      )}
    </article>
  );
}

export default function ConfigTemplates() {
  const [configs, setConfigs] = useState<ConfigSummary[]>([]);
  const [templates, setTemplates] = useState<ConfigTemplate[]>([]);
  const [newTemplateKey, setNewTemplateKey] = useState(0);
  const [loading, setLoading] = useState(true);
  const [error, setError] = useState<string | null>(null);

  const load = useCallback(async () => {
    try {
      const [configData, templateData] = await Promise.all([fetchConfigs(), fetchConfigTemplates()]);
      setConfigs(configData);
      setTemplates(templateData);
      setError(null);
    } catch (err) {
      console.error("Failed to load configuration templates:", err);
      setError("Failed to load configuration templates");
    } finally {
      setLoading(false);
    }
  }, []);

  useEffect(() => {
    load();
  }, [load]);

  const upsert = (template: ConfigTemplate) =>
    setTemplates((prev) =>
      prev.some((candidate) => candidate.id === template.id)
        ? prev.map((candidate) => (candidate.id === template.id ? template : candidate))
        : [...prev, template],
    );

  const builtIns = templates.filter((template) => template.builtIn);
  const userTemplates = templates.filter((template) => !template.builtIn);

  return (
    <div className="min-h-screen bg-slate-950 text-slate-100">
      <Header />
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
            <section aria-label="New template" className="rounded-2xl border border-slate-800 bg-slate-900/50 p-4 space-y-3">
              <h2 className="text-sm font-semibold text-slate-300">New template</h2>
              <p className="text-xs text-slate-500">
                A template picks a configuration for each task step. Choose one when creating a task; tasks keep the
                mapping they were created with even if the template later changes.
              </p>
              <TemplateEditor
                key={newTemplateKey}
                configs={configs}
                initial={draftFor(configs[0]?.name ?? "")}
                submitLabel="Create template"
                onSubmit={async (draft) => {
                  upsert(await createConfigTemplate(draft));
                  setNewTemplateKey((key) => key + 1);
                }}
              />
            </section>

            <section aria-label="Templates" className="space-y-3">
              <h2 className="text-sm font-semibold text-slate-300">Templates</h2>
              {userTemplates.length === 0 ? (
                <p className="text-sm text-slate-400">No templates saved yet.</p>
              ) : (
                <div className="grid grid-cols-1 lg:grid-cols-2 gap-4">
                  {userTemplates.map((template) => (
                    <TemplateCard
                      key={template.id}
                      template={template}
                      configs={configs}
                      onSaved={upsert}
                      onDeleted={(id) => setTemplates((prev) => prev.filter((candidate) => candidate.id !== id))}
                    />
                  ))}
                </div>
              )}
            </section>

            <section aria-label="Built-in templates" className="space-y-3">
              <h2 className="text-sm font-semibold text-slate-300">Built-in</h2>
              <p className="text-xs text-slate-500">One per configuration, using it for every step.</p>
              <div className="grid grid-cols-1 lg:grid-cols-2 gap-4">
                {builtIns.map((template) => (
                  <BuiltInTemplateCard key={template.id} template={template} configs={configs} />
                ))}
              </div>
            </section>
          </>
        )}
      </main>
      <Footer />
    </div>
  );
}
