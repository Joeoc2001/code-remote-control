import crypto from "node:crypto";
import { mkdirSync, readFileSync, renameSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import { TASK_STEPS } from "../types.js";
import type { ConfigTemplate, TaskStep } from "../types.js";

type StoredTemplate = Omit<ConfigTemplate, "builtIn">;

export type ConfigTemplatePatch = Partial<Pick<ConfigTemplate, "name" | "configByStep">>;

export function isCompleteConfigByStep(value: unknown): value is Record<TaskStep, string> {
  if (typeof value !== "object" || value === null || Array.isArray(value)) return false;
  const record = value as Record<string, unknown>;
  return (
    Object.keys(record).length === TASK_STEPS.length && TASK_STEPS.every((step) => typeof record[step] === "string")
  );
}

function isStoredTemplate(value: unknown): value is StoredTemplate {
  if (typeof value !== "object" || value === null || Array.isArray(value)) return false;
  const stored = value as Record<string, unknown>;
  return (
    Object.keys(stored).length === 3 &&
    typeof stored.id === "string" &&
    typeof stored.name === "string" &&
    isCompleteConfigByStep(stored.configByStep)
  );
}

function toTemplate(stored: StoredTemplate): ConfigTemplate {
  return { ...stored, configByStep: { ...stored.configByStep }, builtIn: false };
}

export class ConfigTemplateStore {
  private templates: StoredTemplate[] = [];
  private readonly templatesPath: string;

  constructor(stateDir: string) {
    mkdirSync(stateDir, { recursive: true });
    this.templatesPath = join(stateDir, "config-templates.json");

    let raw: string | null = null;
    try {
      raw = readFileSync(this.templatesPath, "utf-8");
    } catch (err) {
      if ((err as NodeJS.ErrnoException).code !== "ENOENT") throw err;
    }

    if (raw !== null) {
      const parsed: unknown = JSON.parse(raw);
      if (!Array.isArray(parsed) || !parsed.every(isStoredTemplate)) {
        throw new Error(
          `Configuration-template store file ${this.templatesPath} is malformed: expected an array of templates with id, name and a configuration for every step`,
        );
      }
      this.templates = parsed;
    }
  }

  list(): ConfigTemplate[] {
    return this.templates.map(toTemplate);
  }

  get(id: string): ConfigTemplate | null {
    const stored = this.templates.find((template) => template.id === id);
    return stored ? toTemplate(stored) : null;
  }

  add(name: string, configByStep: Record<TaskStep, string>): ConfigTemplate {
    const stored: StoredTemplate = { id: crypto.randomUUID(), name, configByStep: { ...configByStep } };
    this.templates = [...this.templates, stored];
    this.persist();
    return toTemplate(stored);
  }

  update(id: string, patch: ConfigTemplatePatch): ConfigTemplate | null {
    const existing = this.templates.find((template) => template.id === id);
    if (!existing) return null;

    const updated: StoredTemplate = {
      id,
      name: patch.name ?? existing.name,
      configByStep: { ...(patch.configByStep ?? existing.configByStep) },
    };
    this.templates = this.templates.map((template) => (template.id === id ? updated : template));
    this.persist();
    return toTemplate(updated);
  }

  remove(id: string): ConfigTemplate | null {
    const existing = this.templates.find((template) => template.id === id);
    if (!existing) return null;

    this.templates = this.templates.filter((template) => template.id !== id);
    this.persist();
    return toTemplate(existing);
  }

  private persist(): void {
    const stagingPath = `${this.templatesPath}.${process.pid}.tmp`;
    writeFileSync(stagingPath, `${JSON.stringify(this.templates, null, 2)}\n`, "utf-8");
    renameSync(stagingPath, this.templatesPath);
  }
}
