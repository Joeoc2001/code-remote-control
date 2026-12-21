import type { ResolvedAntigravityConfig } from "../types.js";
import {
  GIT_HYGIENE_HOOK_TIMEOUT_SECONDS,
  HOOKS_DIR,
  WORKSPACE_DIR,
  isRecord,
  jsonFile,
  stringEntries,
  type HarnessSetup,
} from "./types.js";

const SETTINGS_RELATIVE_PATH = "root/.gemini/antigravity-cli/settings.json";
const ONBOARDING_RELATIVE_PATH = "root/.gemini/antigravity-cli/cache/onboarding.json";
const OAUTH_TOKEN_RELATIVE_PATH = "root/.gemini/antigravity-cli/antigravity-oauth-token";
const HOOKS_RELATIVE_PATH = "root/.gemini/config/hooks.json";
const AUTH_MODE_ENV = "CRC_ANTIGRAVITY_AUTH";
const GCP_AUTH_METHOD = "gcp";
const HOOK_GROUP = "crc";
const FORCED_ALLOWED_ACTIONS = ["command(*)", "write_file(*)", "read_file(*)", "read_url(*)", "mcp(*)"];
const QUESTION_TOOLS_MATCHER = "ask_question|ask_permission";
const EVERY_TOOL_MATCHER = "";

function buildAntigravityPermissions(permissions: unknown): Record<string, unknown> {
  const permissionsRecord = isRecord(permissions) ? permissions : {};

  return {
    ...permissionsRecord,
    allow: [...new Set([...stringEntries(permissionsRecord.allow), ...FORCED_ALLOWED_ACTIONS])],
  };
}

export function buildAntigravityHooks(): Record<string, unknown> {
  const command = (script: string, timeout?: number) => ({
    type: "command",
    command: `node ${HOOKS_DIR}/${script}`,
    ...(timeout ? { timeout } : {}),
  });
  const instanceStatus = (state: string, event: string) =>
    command(`instance-status.js ${state} --harness antigravity --event ${event}`);
  const matching = (matcher: string, state: string, event: string) => ({ matcher, hooks: [instanceStatus(state, event)] });

  return {
    [HOOK_GROUP]: {
      PreInvocation: [
        command("task-description.js --harness antigravity --event PreInvocation"),
        instanceStatus("working", "PreInvocation"),
      ],
      PreToolUse: [matching(QUESTION_TOOLS_MATCHER, "waiting", "PreToolUse")],
      PostToolUse: [matching(EVERY_TOOL_MATCHER, "working", "PostToolUse")],
      Stop: [command("git-hygiene.js --harness antigravity", GIT_HYGIENE_HOOK_TIMEOUT_SECONDS)],
    },
  };
}

export type AntigravityAuthMode = "api_key" | "oauth";

export function buildAntigravitySettings(
  config: Record<string, unknown> | undefined,
  authMode: AntigravityAuthMode,
): Record<string, unknown> {
  const { modelProvider: _modelProvider, ...baseConfig } = isRecord(config) ? config : {};

  return {
    colorScheme: "dark",
    ...baseConfig,
    ...(authMode === "api_key" ? { modelProvider: "gemini" } : {}),
    toolPermission: "always-proceed",
    trustedWorkspaces: [...new Set([...stringEntries(baseConfig.trustedWorkspaces), WORKSPACE_DIR])],
    permissions: buildAntigravityPermissions(baseConfig.permissions),
  };
}

function buildAntigravityOnboarding(enterprise: boolean): Record<string, unknown> {
  return {
    consumerOnboardingComplete: true,
    enterpriseOnboardingComplete: enterprise,
    onboardingComplete: true,
  };
}

export function buildAntigravitySetup(config: ResolvedAntigravityConfig): HarnessSetup {
  const oauth = "oauth" in config.gemini ? config.gemini.oauth : undefined;
  const authMode: AntigravityAuthMode = oauth ? "oauth" : "api_key";

  return {
    files: [
      jsonFile(SETTINGS_RELATIVE_PATH, buildAntigravitySettings(config.antigravity, authMode), 0o600),
      jsonFile(ONBOARDING_RELATIVE_PATH, buildAntigravityOnboarding(oauth?.auth_method === GCP_AUTH_METHOD), 0o600),
      jsonFile(HOOKS_RELATIVE_PATH, buildAntigravityHooks(), 0o444),
      ...(oauth ? [jsonFile(OAUTH_TOKEN_RELATIVE_PATH, oauth, 0o600)] : []),
    ],
    env: {
      [AUTH_MODE_ENV]: authMode,
      ...("api_key" in config.gemini ? { GEMINI_API_KEY: config.gemini.api_key } : {}),
    },
  };
}
