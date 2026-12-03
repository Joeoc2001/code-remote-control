import { test, describe } from "node:test";
import assert from "node:assert/strict";
import { AGENT_DISPLAY_NAMES, agentKindSchema, configFileSchema, resolveConfigFile } from "@crc/shared";

const base = {
  root_domain: "example.com",
  git: { email: "bot@example.com", username: "bot" },
};

const GEMINI_OAUTH = {
  auth_method: "consumer",
  token: { access_token: "ya29.access", refresh_token: "1//refresh", token_type: "Bearer", expiry: "2026-12-03T09:00:00Z" },
};

function resolve(file: Record<string, unknown>) {
  return resolveConfigFile(configFileSchema.parse({ ...base, ...file })).configurations;
}

describe("agent selection in configurations", () => {
  test("a configuration with no agent is a claude configuration, so existing files keep working", () => {
    const [resolved] = resolve({ oauth: { accessToken: "token" }, configurations: [{ name: "default" }] });

    assert.equal(resolved.agent, "claude");
    assert.deepEqual(resolved, { name: "default", agent: "claude", oauth: { accessToken: "token" }, claude: undefined, env: undefined, docker: undefined });
  });

  test("an antigravity configuration resolves its gemini credentials and antigravity settings", () => {
    const [resolved] = resolve({
      configurations: [{ name: "gemini", agent: "antigravity", gemini: { api_key: "key" }, antigravity: { model: "gemini-3.1-pro" } }],
    });

    assert.deepEqual(resolved, {
      name: "gemini",
      agent: "antigravity",
      gemini: { api_key: "key" },
      antigravity: { model: "gemini-3.1-pro" },
      env: undefined,
      docker: undefined,
    });
  });

  test("claude and antigravity configurations can sit side by side, each inheriting its own top-level defaults", () => {
    const [claude, antigravity] = resolve({
      oauth: { accessToken: "token" },
      claude: { model: "opus" },
      gemini: { api_key: "key" },
      antigravity: { model: "gemini-3.1-pro", effort: "low" },
      env: { SHARED: "1" },
      configurations: [{ name: "claude" }, { name: "gemini", agent: "antigravity", antigravity: { effort: "high" } }],
    });

    assert.equal(claude.agent, "claude");
    assert.deepEqual(claude.agent === "claude" && claude.claude, { model: "opus" });
    assert.ok(!("gemini" in claude) && !("antigravity" in claude));

    assert.equal(antigravity.agent, "antigravity");
    assert.deepEqual(antigravity.agent === "antigravity" && antigravity.gemini, { api_key: "key" });
    assert.deepEqual(antigravity.agent === "antigravity" && antigravity.antigravity, { model: "gemini-3.1-pro", effort: "high" });
    assert.ok(!("oauth" in antigravity) && !("claude" in antigravity));
    assert.deepEqual(antigravity.env, { SHARED: "1" });
  });

  test("a top-level agent is the default and a configuration can override it either way", () => {
    const [inherited, overridden] = resolve({
      agent: "antigravity",
      oauth: { accessToken: "token" },
      gemini: { api_key: "key" },
      configurations: [{ name: "inherits" }, { name: "overrides", agent: "claude" }],
    });

    assert.equal(inherited.agent, "antigravity");
    assert.equal(overridden.agent, "claude");
  });

  test("an antigravity configuration without gemini credentials fails at load time, naming the configuration", () => {
    assert.throws(
      () => resolve({ oauth: { accessToken: "token" }, configurations: [{ name: "gemini", agent: "antigravity" }] }),
      /Configuration 'gemini' uses the antigravity agent but has no gemini block and no top-level gemini default is set/,
    );
  });

  test("an antigravity configuration can sign in with a Google account token instead of an API key", () => {
    const [resolved] = resolve({
      configurations: [{ name: "subscription", agent: "antigravity", gemini: { oauth: GEMINI_OAUTH } }],
    });

    assert.deepEqual(resolved.agent === "antigravity" && resolved.gemini, { oauth: GEMINI_OAUTH });
  });

  test("the Google account token keeps every field of the captured file, including ones the schema does not name", () => {
    const captured = {
      ...GEMINI_OAUTH,
      user_tier: "g1-pro-tier",
      project_id: "my-project",
      token: { ...GEMINI_OAUTH.token, id_token: "id", scope: "openid email" },
    };
    const [resolved] = resolve({ configurations: [{ name: "subscription", agent: "antigravity", gemini: { oauth: captured } }] });

    assert.deepEqual(resolved.agent === "antigravity" && resolved.gemini, { oauth: captured });
  });

  test("antigravity configurations inherit a top-level Google account token", () => {
    const [resolved] = resolve({ gemini: { oauth: GEMINI_OAUTH }, configurations: [{ name: "subscription", agent: "antigravity" }] });

    assert.deepEqual(resolved.agent === "antigravity" && resolved.gemini, { oauth: GEMINI_OAUTH });
  });

  test("a configuration's own Google account token replaces the top-level one wholesale", () => {
    const own = { auth_method: "gcp", project_id: "p", token: { refresh_token: "own-refresh" } };
    const [resolved] = resolve({
      gemini: { oauth: GEMINI_OAUTH },
      configurations: [{ name: "subscription", agent: "antigravity", gemini: { oauth: own } }],
    });

    assert.deepEqual(resolved.agent === "antigravity" && resolved.gemini, { oauth: own });
  });

  test("a gemini block with both an API key and a Google account token is rejected", () => {
    assert.throws(
      () => resolve({ configurations: [{ name: "x", agent: "antigravity", gemini: { api_key: "key", oauth: GEMINI_OAUTH } }] }),
      /a gemini block must set exactly one of api_key or oauth/,
    );
    assert.throws(
      () => resolve({ oauth: { accessToken: "token" }, gemini: { api_key: "key", oauth: GEMINI_OAUTH }, configurations: [{ name: "x" }] }),
      /a gemini block must set exactly one of api_key or oauth/,
    );
  });

  test("a gemini block with neither an API key nor a Google account token is rejected", () => {
    assert.throws(
      () => resolve({ configurations: [{ name: "x", agent: "antigravity", gemini: {} }] }),
      /a gemini block must set exactly one of api_key or oauth/,
    );
  });

  test("mixing a top-level API key with a configuration's Google account token fails at load time, naming the configuration", () => {
    for (const [topLevel, own] of [
      [{ api_key: "key" }, { oauth: GEMINI_OAUTH }],
      [{ oauth: GEMINI_OAUTH }, { api_key: "key" }],
    ]) {
      assert.throws(
        () => resolve({ gemini: topLevel, configurations: [{ name: "mixed", agent: "antigravity", gemini: own }] }),
        /Configuration 'mixed' ends up with both gemini\.api_key and gemini\.oauth once the top-level gemini default is merged in/,
      );
    }
  });

  test("a mixed top-level default does not break claude configurations that never use it", () => {
    assert.doesNotThrow(() =>
      resolve({
        oauth: { accessToken: "token" },
        gemini: { api_key: "key" },
        configurations: [{ name: "claude", gemini: { oauth: GEMINI_OAUTH } }, { name: "api", agent: "antigravity" }],
      }),
    );
  });

  test("rejects a Google account token that could not sign in: no auth method, no token, or no refresh token", () => {
    const withOauth = (oauth: unknown) => () => resolve({ configurations: [{ name: "x", agent: "antigravity", gemini: { oauth } }] });

    assert.throws(withOauth({ token: GEMINI_OAUTH.token }));
    assert.throws(withOauth({ auth_method: "", token: GEMINI_OAUTH.token }));
    assert.throws(withOauth({ auth_method: "consumer" }));
    assert.throws(withOauth({ auth_method: "consumer", token: { access_token: "ya29.access" } }));
    assert.throws(withOauth({ auth_method: "consumer", token: { refresh_token: "" } }));
    assert.throws(withOauth("1//refresh"));
  });

  test("an antigravity configuration does not need an oauth block", () => {
    assert.doesNotThrow(() => resolve({ configurations: [{ name: "gemini", agent: "antigravity", gemini: { api_key: "key" } }] }));
  });

  test("a claude configuration without oauth still fails at load time, even when gemini credentials exist", () => {
    assert.throws(
      () => resolve({ gemini: { api_key: "key" }, configurations: [{ name: "default" }] }),
      /Configuration 'default' uses the claude agent but has no oauth block and no top-level oauth default is set/,
    );
  });

  test("rejects an agent it does not know and an empty api key", () => {
    assert.throws(() => resolve({ configurations: [{ name: "x", agent: "codex", oauth: { accessToken: "token" } }] }));
    assert.throws(() => resolve({ configurations: [{ name: "x", agent: "antigravity", gemini: { api_key: "" } }] }));
    assert.throws(() => resolve({ configurations: [{ name: "x", agent: "antigravity", gemini: {} }] }));
  });

  test("every agent has a display name for the UI", () => {
    assert.deepEqual(Object.keys(AGENT_DISPLAY_NAMES).sort(), [...agentKindSchema.options].sort());
    assert.equal(AGENT_DISPLAY_NAMES.claude, "Claude Code");
    assert.equal(AGENT_DISPLAY_NAMES.antigravity, "Antigravity");
  });
});
