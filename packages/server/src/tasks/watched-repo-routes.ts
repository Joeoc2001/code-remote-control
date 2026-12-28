import { Router } from "express";
import type { Forge } from "../forge/index.js";
import type {
  CreateWatchedRepoRequest,
  RepoSource,
  ResolvedConfigFile,
  UpdateWatchedRepoRequest,
  WatchedRepo,
} from "../types.js";
import { parseRepo } from "../validation.js";
import type { ConfigTemplateStore } from "./config-template-store.js";
import { resolveTaskConfig } from "./new-task.js";
import type { WatchedRepoPatch, WatchedRepoStore } from "./watched-repo-store.js";

export interface WatchedRepoRouteDeps {
  watchedRepos: WatchedRepoStore;
  templates: ConfigTemplateStore;
  loadConfigurations(): Promise<ResolvedConfigFile>;
  getForge(source: RepoSource): Pick<Forge, "listReviewRequests">;
  broadcastWatchedRepoUpdated(watch: WatchedRepo): void;
  broadcastWatchedRepoRemoved(id: string): void;
  now(): Date;
}

export function createWatchedReposRouter(deps: WatchedRepoRouteDeps): Router {
  const router = Router();
  const store = deps.watchedRepos;

  const resolveConfig = async (choice: Parameters<typeof resolveTaskConfig>[0]) => {
    const configNames = (await deps.loadConfigurations()).configurations.map((config) => config.name);
    return resolveTaskConfig(choice, configNames, deps.templates);
  };

  router.get("/api/watched-repos", (_req, res) => {
    res.json(store.list());
  });

  router.post("/api/watched-repos", async (req, res) => {
    try {
      const { repoSource, repoFullName, templateId, configName, configByStep } = req.body as CreateWatchedRepoRequest;
      const repo = parseRepo(repoSource, repoFullName);
      if ("error" in repo) {
        res.status(400).json({ error: repo.error });
        return;
      }

      const resolved = await resolveConfig({ templateId, configName, configByStep });
      if ("error" in resolved) {
        res.status(400).json({ error: resolved.error });
        return;
      }

      const alreadyWatched = { error: `${repo.repoFullName} is already watched` };
      if (store.findByRepo(repo)) {
        res.status(409).json(alreadyWatched);
        return;
      }

      let openIds: string[];
      try {
        openIds = (await deps.getForge(repo.repoSource).listReviewRequests(repo.repoFullName)).map(({ id }) => id);
      } catch (err) {
        console.error(`Error listing open PRs/MRs of ${repo.repoFullName}:`, err);
        const message = err instanceof Error ? err.message : String(err);
        res.status(502).json({ error: `Could not list the open PRs/MRs of ${repo.repoFullName}: ${message}` });
        return;
      }

      if (store.findByRepo(repo)) {
        res.status(409).json(alreadyWatched);
        return;
      }

      const watch = store.add({
        repoSource: repo.repoSource,
        repoFullName: repo.repoFullName,
        configByStep: resolved.value,
        seenReviewRequestIds: openIds,
        createdAt: deps.now().toISOString(),
      });
      deps.broadcastWatchedRepoUpdated(watch);
      res.status(201).json(watch);
    } catch (err) {
      console.error("Error watching repository:", err);
      res.status(500).json({ error: "Failed to watch repository" });
    }
  });

  router.patch("/api/watched-repos/:id", async (req, res) => {
    try {
      const { paused, templateId, configName, configByStep } = req.body as UpdateWatchedRepoRequest;
      const changesConfig = templateId !== undefined || configName !== undefined || configByStep !== undefined;
      if (paused === undefined && !changesConfig) {
        res.status(400).json({ error: "Provide paused, templateId or configName" });
        return;
      }
      if (paused !== undefined && typeof paused !== "boolean") {
        res.status(400).json({ error: "paused must be a boolean" });
        return;
      }

      const patch: WatchedRepoPatch = { error: null };
      if (paused !== undefined) patch.paused = paused;
      if (changesConfig) {
        const resolved = await resolveConfig({ templateId, configName, configByStep });
        if ("error" in resolved) {
          res.status(400).json({ error: resolved.error });
          return;
        }
        patch.configByStep = resolved.value;
      }

      const updated = store.update(req.params.id, patch);
      if (!updated) {
        res.status(404).json({ error: "Watched repository not found" });
        return;
      }
      deps.broadcastWatchedRepoUpdated(updated);
      res.json(updated);
    } catch (err) {
      console.error("Error updating watched repository:", err);
      res.status(500).json({ error: "Failed to update watched repository" });
    }
  });

  router.delete("/api/watched-repos/:id", (req, res) => {
    if (!store.remove(req.params.id)) {
      res.status(404).json({ error: "Watched repository not found" });
      return;
    }
    deps.broadcastWatchedRepoRemoved(req.params.id);
    res.status(204).send();
  });

  return router;
}
