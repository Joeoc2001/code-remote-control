import { readFile } from "node:fs/promises";
import { z } from "zod";
import { configFileSchema, resolveConfigFile, type ResolvedConfigFile } from "./types.js";

type Env = Record<string, string | undefined>;

let configCache: ResolvedConfigFile | null = null;

export const CRC_CONFIG_PATH = process.env.CRC_CONFIG_PATH || "/configs/environments.json";

const DEFAULT_SECRETS_PATH = "/configs/secrets.json";
const SECRET_REFERENCE = /\$\{secret:([^}]+)\}/g;

const secretsFileSchema = z.record(z.string(), z.string());

export type Secrets = z.infer<typeof secretsFileSchema>;

function isMissingFile(error: unknown): boolean {
  return error instanceof Error && "code" in error && error.code === "ENOENT";
}

export async function loadSecrets(env: Env = process.env): Promise<Secrets> {
  const explicitPath = env.CRC_SECRETS_PATH;
  let raw: string;
  try {
    raw = await readFile(explicitPath || DEFAULT_SECRETS_PATH, "utf-8");
  } catch (error) {
    if (!explicitPath && isMissingFile(error)) return {};
    throw error;
  }
  return secretsFileSchema.parse(JSON.parse(raw));
}

export function substituteSecrets<T>(value: T, secrets: Secrets): T {
  const missing = new Set<string>();
  const substitute = (node: unknown): unknown => {
    if (typeof node === "string") {
      return node.replace(SECRET_REFERENCE, (_reference, name: string) => {
        if (Object.hasOwn(secrets, name)) return secrets[name];
        missing.add(name);
        return "";
      });
    }
    if (Array.isArray(node)) return node.map(substitute);
    if (node !== null && typeof node === "object") {
      return Object.fromEntries(Object.entries(node).map(([key, child]) => [key, substitute(child)]));
    }
    return node;
  };
  const substituted = substitute(value) as T;
  for (const name of missing) {
    console.warn(`Secret "${name}" is referenced in the configuration but is not defined: using an empty string.`);
  }
  return substituted;
}

export async function loadConfigurations(): Promise<ResolvedConfigFile> {
  if (configCache) return configCache;
  const raw = await readFile(CRC_CONFIG_PATH, "utf-8");
  const parsed = configFileSchema.parse(JSON.parse(raw));
  configCache = resolveConfigFile(substituteSecrets(parsed, await loadSecrets()));
  return configCache;
}

export interface ForgeToken {
  envName: string;
  value: string;
}

export function agentToken(env: Env, envName: string): ForgeToken {
  return { envName, value: env[envName] || "" };
}

export function mergeToken(env: Env, agentEnvName: string, mergeEnvName: string): ForgeToken {
  const value = env[mergeEnvName];
  return value ? { envName: mergeEnvName, value } : agentToken(env, agentEnvName);
}

export const PORT = parseInt(process.env.PORT || "3000", 10);
export const GITHUB_AGENT_TOKEN = agentToken(process.env, "GITHUB_TOKEN");
export const GITLAB_AGENT_TOKEN = agentToken(process.env, "GITLAB_TOKEN");
export const GITHUB_MERGE_TOKEN = mergeToken(process.env, "GITHUB_TOKEN", "GITHUB_MERGE_TOKEN");
export const GITLAB_MERGE_TOKEN = mergeToken(process.env, "GITLAB_TOKEN", "GITLAB_MERGE_TOKEN");
export const CRC_ENV_IMAGE =
  process.env.CRC_ENV_IMAGE || "ghcr.io/joeoc2001/code-remote-control-env:latest";
export const CRC_STATE_DIR = process.env.CRC_STATE_DIR || "/data";

const MERGE_TOKEN_PAIRS = [
  { agent: "GITHUB_TOKEN", merge: "GITHUB_MERGE_TOKEN" },
  { agent: "GITLAB_TOKEN", merge: "GITLAB_MERGE_TOKEN" },
];

export function validateEnvironment(env: Env = process.env): void {
  const missing: string[] = [];
  if (!env.GITHUB_TOKEN) missing.push("GITHUB_TOKEN");
  if (missing.length > 0) {
    throw new Error(`Missing required environment variables: ${missing.join(", ")}`);
  }

  for (const { agent, merge } of MERGE_TOKEN_PAIRS) {
    if (!env[agent]) {
      if (env[merge]) throw new Error(`${merge} is set but ${agent} is not.`);
      continue;
    }
    if (!env[merge]) {
      console.warn(
        `${merge} is not set: merging approved Task PRs/MRs will use ${agent}, which may be refused under branch protection.`,
      );
    } else if (env[merge] === env[agent]) {
      throw new Error(`${merge} must differ from ${agent}: the merge token is meant to be more privileged than the agent token.`);
    }
  }
}
