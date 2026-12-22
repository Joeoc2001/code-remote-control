import { TASK_STEPS, type TaskStep } from "../types";
import { TASK_STEP_LABELS } from "./taskStepLabels";

export function describeConfig(configByStep: Record<TaskStep, string> | null): string {
  if (!configByStep) return "No configuration stored yet";
  const base = configByStep.create_issue;
  const overrides = TASK_STEPS.filter((step) => configByStep[step] !== base).map(
    (step) => `${TASK_STEP_LABELS[step]}: ${configByStep[step]}`,
  );
  return overrides.length === 0 ? base : `${base} (${overrides.join(", ")})`;
}
