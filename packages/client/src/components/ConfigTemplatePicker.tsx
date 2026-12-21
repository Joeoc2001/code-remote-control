import type { ConfigSummary, ConfigTemplate, TaskStep } from "../types";
import { TASK_STEPS } from "../types";
import ConfigStepPicker, { configOptionLabel, pickConfigOverrides } from "./ConfigStepPicker";
import { describeConfig } from "./configDescription";

export const CUSTOM_CONFIG = "custom";

export interface ConfigPickerState {
  selection: string;
  configName: string;
  configByStep: Partial<Record<TaskStep, string>>;
  customised: boolean;
}

export type ConfigChoice =
  | { templateId: string }
  | { configName: string; configByStep?: Partial<Record<TaskStep, string>> };

export const EMPTY_CONFIG_PICKER: ConfigPickerState = {
  selection: "",
  configName: "",
  configByStep: {},
  customised: false,
};

function customStateFrom(configByStep: Record<TaskStep, string>): ConfigPickerState {
  const configName = configByStep.create_issue;
  const overrides = Object.fromEntries(
    TASK_STEPS.flatMap((step) => (configByStep[step] !== configName ? [[step, configByStep[step]]] : [])),
  ) as Partial<Record<TaskStep, string>>;
  return { selection: CUSTOM_CONFIG, configName, configByStep: overrides, customised: Object.keys(overrides).length > 0 };
}

function sameMapping(a: Record<TaskStep, string>, b: Record<TaskStep, string>): boolean {
  return TASK_STEPS.every((step) => a[step] === b[step]);
}

export function defaultConfigPicker(templates: ConfigTemplate[], configs: ConfigSummary[]): ConfigPickerState {
  return {
    ...EMPTY_CONFIG_PICKER,
    selection: templates.find((template) => template.builtIn)?.id ?? "",
    configName: configs[0]?.name ?? "",
  };
}

export function configPickerFor(
  configByStep: Record<TaskStep, string> | null,
  templates: ConfigTemplate[],
  configs: ConfigSummary[],
): ConfigPickerState {
  if (configByStep === null) return defaultConfigPicker(templates, configs);
  const match = templates.find((template) => sameMapping(template.configByStep, configByStep));
  return match ? { ...defaultConfigPicker(templates, configs), selection: match.id } : customStateFrom(configByStep);
}

export function configChoice(state: ConfigPickerState, steps: readonly TaskStep[]): ConfigChoice | null {
  if (state.selection === "") return null;
  if (state.selection !== CUSTOM_CONFIG) return { templateId: state.selection };
  if (state.configName === "") return null;
  return {
    configName: state.configName,
    configByStep: state.customised ? pickConfigOverrides(steps, state.configByStep) : undefined,
  };
}

interface ConfigTemplatePickerProps {
  configs: ConfigSummary[];
  templates: ConfigTemplate[];
  steps: readonly TaskStep[];
  value: ConfigPickerState;
  onChange: (value: ConfigPickerState) => void;
}

export default function ConfigTemplatePicker({ configs, templates, steps, value, onChange }: ConfigTemplatePickerProps) {
  const builtIns = templates.filter((template) => template.builtIn);
  const userTemplates = templates.filter((template) => !template.builtIn);
  const selectedTemplate = templates.find((template) => template.id === value.selection) ?? null;

  const builtInLabel = (template: ConfigTemplate) => {
    const config = configs.find((candidate) => candidate.name === template.name);
    return config ? configOptionLabel(config) : template.name;
  };

  const select = (selection: string) => {
    if (selection !== CUSTOM_CONFIG) {
      onChange({ ...value, selection });
      return;
    }
    onChange(selectedTemplate ? customStateFrom(selectedTemplate.configByStep) : { ...value, selection });
  };

  return (
    <div>
      <label className="block text-sm font-medium text-slate-300 mb-1">
        Configuration
        <select
          value={value.selection}
          onChange={(e) => select(e.target.value)}
          className="mt-1 w-full bg-slate-800 border border-slate-700 text-slate-100 rounded-lg px-3 py-2 text-sm font-normal"
        >
          <optgroup label="Built-in">
            {builtIns.map((template) => (
              <option key={template.id} value={template.id}>
                {builtInLabel(template)}
              </option>
            ))}
          </optgroup>
          {userTemplates.length > 0 && (
            <optgroup label="Templates">
              {userTemplates.map((template) => (
                <option key={template.id} value={template.id}>
                  {template.name}
                </option>
              ))}
            </optgroup>
          )}
          <option value={CUSTOM_CONFIG}>Custom (one-off)…</option>
        </select>
      </label>
      {selectedTemplate && !selectedTemplate.builtIn && (
        <p className="mt-1 text-xs text-slate-400 break-words" data-testid="template-summary">
          {describeConfig(selectedTemplate.configByStep)}
        </p>
      )}
      {value.selection === CUSTOM_CONFIG && (
        <div className="mt-2 border-l-2 border-slate-700 pl-3">
          <ConfigStepPicker
            label="Base for every step"
            configs={configs}
            steps={steps}
            configName={value.configName}
            onConfigNameChange={(configName) => onChange({ ...value, configName })}
            configByStep={value.configByStep}
            onConfigByStepChange={(configByStep) => onChange({ ...value, configByStep })}
            customised={value.customised}
            onCustomisedChange={(customised) => onChange({ ...value, customised })}
          />
        </div>
      )}
    </div>
  );
}
