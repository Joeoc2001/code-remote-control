import { TASK_STEPS } from "../types.js";
import type { ConfigTemplate, TaskStep } from "../types.js";
import type { ConfigTemplateStore } from "./config-template-store.js";

export const BUILT_IN_TEMPLATE_PREFIX = "builtin:";

export function isBuiltInTemplateId(id: string): boolean {
  return id.startsWith(BUILT_IN_TEMPLATE_PREFIX);
}

export function builtInTemplates(configNames: readonly string[]): ConfigTemplate[] {
  return configNames.map((configName) => ({
    id: `${BUILT_IN_TEMPLATE_PREFIX}${configName}`,
    name: configName,
    configByStep: Object.fromEntries(TASK_STEPS.map((step) => [step, configName])) as Record<TaskStep, string>,
    builtIn: true,
  }));
}

export function listTemplates(store: ConfigTemplateStore, configNames: readonly string[]): ConfigTemplate[] {
  return [...builtInTemplates(configNames), ...store.list()];
}

export function findTemplate(
  store: ConfigTemplateStore,
  configNames: readonly string[],
  id: string,
): ConfigTemplate | null {
  return listTemplates(store, configNames).find((template) => template.id === id) ?? null;
}
