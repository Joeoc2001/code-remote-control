import { AGENT_DISPLAY_NAMES, type ConfigSummary, type TaskStep } from "../types";
import { TASK_STEP_LABELS } from "./taskStepLabels";

interface ConfigStepPickerProps {
  configs: ConfigSummary[];
  steps: readonly TaskStep[];
  configName: string;
  onConfigNameChange: (configName: string) => void;
  configByStep: Partial<Record<TaskStep, string>>;
  onConfigByStepChange: (configByStep: Partial<Record<TaskStep, string>>) => void;
  customised: boolean;
  onCustomisedChange: (customised: boolean) => void;
  label?: string;
}

interface ConfigStepGridProps {
  configs: ConfigSummary[];
  steps: readonly TaskStep[];
  configByStep: Partial<Record<TaskStep, string>>;
  fallback: string;
  onChange: (configByStep: Partial<Record<TaskStep, string>>) => void;
}

export function configOptionLabel(config: ConfigSummary): string {
  return `${config.name} · ${AGENT_DISPLAY_NAMES[config.agent]}`;
}

export function pickConfigOverrides(
  steps: readonly TaskStep[],
  configByStep: Partial<Record<TaskStep, string>>,
): Partial<Record<TaskStep, string>> {
  return Object.fromEntries(steps.flatMap((step) => (configByStep[step] ? [[step, configByStep[step]]] : [])));
}

export function ConfigStepGrid({ configs, steps, configByStep, fallback, onChange }: ConfigStepGridProps) {
  const knownNames = new Set(configs.map((c) => c.name));
  return (
    <div className="grid grid-cols-1 sm:grid-cols-2 gap-2 border border-slate-700 rounded-lg p-3">
      {steps.map((step) => {
        const value = configByStep[step] ?? fallback;
        return (
          <label key={step} className="text-xs text-slate-400">
            {TASK_STEP_LABELS[step]}
            <select
              value={value}
              onChange={(e) => onChange({ ...configByStep, [step]: e.target.value })}
              className="mt-1 w-full bg-slate-800 border border-slate-700 text-slate-100 rounded-lg px-2 py-1.5 text-sm"
            >
              {!knownNames.has(value) && (
                <option value={value} disabled>
                  {value} · missing
                </option>
              )}
              {configs.map((c) => (
                <option key={c.name} value={c.name}>
                  {configOptionLabel(c)}
                </option>
              ))}
            </select>
          </label>
        );
      })}
    </div>
  );
}

export default function ConfigStepPicker({
  configs,
  steps,
  configName,
  onConfigNameChange,
  configByStep,
  onConfigByStepChange,
  customised,
  onCustomisedChange,
  label = "Configuration",
}: ConfigStepPickerProps) {
  return (
    <div>
      <label className="block text-sm font-medium text-slate-300 mb-1">
        {label}
        <select
          value={configName}
          onChange={(e) => onConfigNameChange(e.target.value)}
          className="mt-1 w-full bg-slate-800 border border-slate-700 text-slate-100 rounded-lg px-3 py-2 text-sm font-normal"
        >
          {configs.map((c) => (
            <option key={c.name} value={c.name}>
              {configOptionLabel(c)}
            </option>
          ))}
        </select>
      </label>
      <button
        type="button"
        onClick={() => onCustomisedChange(!customised)}
        className="mt-2 text-xs text-slate-400 hover:text-slate-100"
      >
        {customised ? "▾ Customise per step" : "▸ Customise per step"}
      </button>
      {customised && (
        <div className="mt-2">
          <ConfigStepGrid
            configs={configs}
            steps={steps}
            configByStep={configByStep}
            fallback={configName}
            onChange={onConfigByStepChange}
          />
        </div>
      )}
    </div>
  );
}
