import { Router, type Response } from "express";
import type { ResolvedConfigFile, SaveConfigTemplateRequest, TaskStep } from "../types.js";
import type { ConfigTemplateStore } from "./config-template-store.js";
import { isBuiltInTemplateId, listTemplates } from "./config-templates.js";
import { parseCompleteConfigByStep } from "./new-task.js";

export interface ConfigTemplateRouteDeps {
  templates: ConfigTemplateStore;
  loadConfigurations(): Promise<ResolvedConfigFile>;
}

function normaliseName(name: string): string {
  return name.trim().toLowerCase();
}

export function createConfigTemplatesRouter(deps: ConfigTemplateRouteDeps): Router {
  const router = Router();
  const store = deps.templates;

  async function loadConfigNames(): Promise<string[]> {
    return (await deps.loadConfigurations()).configurations.map((c) => c.name);
  }

  async function parseSaveRequest(
    body: unknown,
    res: Response,
    excludeId: string | null,
  ): Promise<{ name: string; configByStep: Record<TaskStep, string> } | null> {
    const { name, configByStep } = (body ?? {}) as Partial<SaveConfigTemplateRequest>;
    if (typeof name !== "string" || name.trim() === "") {
      res.status(400).json({ error: "name must be a non-empty string" });
      return null;
    }

    const configNames = await loadConfigNames();
    const parsed = parseCompleteConfigByStep(configByStep, new Set(configNames));
    if ("error" in parsed) {
      res.status(400).json({ error: parsed.error });
      return null;
    }

    const trimmed = name.trim();
    const clash = listTemplates(store, configNames).find(
      (template) => template.id !== excludeId && normaliseName(template.name) === normaliseName(trimmed),
    );
    if (clash) {
      res.status(409).json({ error: `A template named '${clash.name}' already exists` });
      return null;
    }
    return { name: trimmed, configByStep: parsed.value };
  }

  function rejectBuiltIn(id: string, res: Response): boolean {
    if (!isBuiltInTemplateId(id)) return false;
    res.status(403).json({ error: "Built-in templates cannot be changed" });
    return true;
  }

  router.get("/api/config-templates", async (_req, res) => {
    try {
      res.json(listTemplates(store, await loadConfigNames()));
    } catch (err) {
      console.error("Error listing configuration templates:", err);
      res.status(500).json({ error: "Failed to list configuration templates" });
    }
  });

  router.post("/api/config-templates", async (req, res) => {
    try {
      const parsed = await parseSaveRequest(req.body, res, null);
      if (parsed === null) return;
      res.status(201).json(store.add(parsed.name, parsed.configByStep));
    } catch (err) {
      console.error("Error creating configuration template:", err);
      res.status(500).json({ error: "Failed to create configuration template" });
    }
  });

  router.put("/api/config-templates/:id", async (req, res) => {
    try {
      const { id } = req.params;
      if (rejectBuiltIn(id, res)) return;
      if (!store.get(id)) {
        res.status(404).json({ error: "Configuration template not found" });
        return;
      }
      const parsed = await parseSaveRequest(req.body, res, id);
      if (parsed === null) return;
      const updated = store.update(id, parsed);
      if (!updated) throw new Error(`Configuration template ${id} disappeared while it was being updated`);
      res.json(updated);
    } catch (err) {
      console.error("Error updating configuration template:", err);
      res.status(500).json({ error: "Failed to update configuration template" });
    }
  });

  router.delete("/api/config-templates/:id", (req, res) => {
    const { id } = req.params;
    if (rejectBuiltIn(id, res)) return;
    if (!store.remove(id)) {
      res.status(404).json({ error: "Configuration template not found" });
      return;
    }
    res.status(204).send();
  });

  return router;
}
