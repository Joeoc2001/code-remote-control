import crypto from "node:crypto";
import { mkdirSync, readFileSync, renameSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import type { RepoSource, TaskStep, WatchedRepo } from "../types.js";
import { parseRepo } from "../validation.js";
import { isCompleteConfigByStep } from "./config-template-store.js";
import { isSameRepo } from "./review-request-link.js";

export type WatchedRepoPatch = Partial<
  Pick<WatchedRepo, "configByStep" | "paused" | "seenReviewRequestIds" | "pendingSince" | "lastCheckedAt" | "error">
>;

export interface NewWatchedRepo {
  repoSource: RepoSource;
  repoFullName: string;
  configByStep: Record<TaskStep, string>;
  seenReviewRequestIds: string[];
  createdAt: string;
}

function isNullableString(value: unknown): boolean {
  return value === null || typeof value === "string";
}

function isTimestampsById(value: unknown): boolean {
  if (typeof value !== "object" || value === null || Array.isArray(value)) return false;
  return Object.values(value).every((since) => typeof since === "string" && !Number.isNaN(Date.parse(since)));
}

function isWatchedRepo(value: unknown): value is WatchedRepo {
  if (typeof value !== "object" || value === null || Array.isArray(value)) return false;
  const stored = value as Record<string, unknown>;
  return (
    typeof stored.id === "string" &&
    !("error" in parseRepo(stored.repoSource, stored.repoFullName)) &&
    typeof stored.createdAt === "string" &&
    isCompleteConfigByStep(stored.configByStep) &&
    typeof stored.paused === "boolean" &&
    Array.isArray(stored.seenReviewRequestIds) &&
    stored.seenReviewRequestIds.every((id) => typeof id === "string") &&
    isTimestampsById(stored.pendingSince) &&
    isNullableString(stored.lastCheckedAt) &&
    isNullableString(stored.error)
  );
}

export class WatchedRepoStore {
  private watches: WatchedRepo[] = [];
  private readonly watchesPath: string;

  constructor(stateDir: string) {
    mkdirSync(stateDir, { recursive: true });
    this.watchesPath = join(stateDir, "watched-repos.json");

    let raw: string | null = null;
    try {
      raw = readFileSync(this.watchesPath, "utf-8");
    } catch (err) {
      if ((err as NodeJS.ErrnoException).code !== "ENOENT") throw err;
    }

    if (raw !== null) {
      const parsed: unknown = JSON.parse(raw);
      if (!Array.isArray(parsed) || !parsed.every(isWatchedRepo)) {
        throw new Error(`Watched-repo store file ${this.watchesPath} is malformed: expected an array of watched repos`);
      }
      const duplicate = parsed.find((watch, index) => parsed.findIndex((other) => isSameRepo(other, watch)) !== index);
      if (duplicate) {
        throw new Error(
          `Watched-repo store file ${this.watchesPath} is malformed: ${duplicate.repoFullName} is watched more than once`,
        );
      }
      this.watches = parsed;
    }
  }

  list(): WatchedRepo[] {
    return [...this.watches];
  }

  get(id: string): WatchedRepo | null {
    return this.watches.find((watch) => watch.id === id) ?? null;
  }

  findByRepo(repo: Pick<WatchedRepo, "repoSource" | "repoFullName">): WatchedRepo | null {
    return this.watches.find((watch) => isSameRepo(watch, repo)) ?? null;
  }

  add(watch: NewWatchedRepo): WatchedRepo {
    if (this.findByRepo(watch)) {
      throw new Error(`${watch.repoFullName} is already watched`);
    }
    const added: WatchedRepo = {
      ...watch,
      id: crypto.randomUUID(),
      paused: false,
      pendingSince: {},
      lastCheckedAt: null,
      error: null,
    };
    this.watches = [...this.watches, added];
    this.persist();
    return added;
  }

  update(id: string, patch: WatchedRepoPatch): WatchedRepo | null {
    const existing = this.get(id);
    if (!existing) return null;
    const updated: WatchedRepo = { ...existing, ...patch };
    this.watches = this.watches.map((watch) => (watch.id === id ? updated : watch));
    this.persist();
    return updated;
  }

  remove(id: string): boolean {
    if (!this.get(id)) return false;
    this.watches = this.watches.filter((watch) => watch.id !== id);
    this.persist();
    return true;
  }

  private persist(): void {
    const stagingPath = `${this.watchesPath}.${process.pid}.tmp`;
    writeFileSync(stagingPath, `${JSON.stringify(this.watches, null, 2)}\n`, "utf-8");
    renameSync(stagingPath, this.watchesPath);
  }
}
