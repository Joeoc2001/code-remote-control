import { describe, it, mock } from "node:test";
import assert from "node:assert/strict";
import { mkdtempSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { agentToken, loadSecrets, mergeToken, substituteSecrets, validateEnvironment } from "./config.js";

describe("substituteSecrets", () => {
  function substitute(value: unknown, secrets: Record<string, string>): { result: unknown; warnings: string[] } {
    const warn = mock.method(console, "warn", () => {});
    try {
      const result = substituteSecrets(value, secrets);
      return { result, warnings: warn.mock.calls.map((call) => String(call.arguments[0])) };
    } finally {
      warn.mock.restore();
    }
  }

  it("replaces references anywhere in nested strings", () => {
    const { result, warnings } = substitute(
      {
        oauth: { accessToken: "${secret:CLAUDE_TOKEN}", expiresAt: 5 },
        env: { URL: "https://user:${secret:PASSWORD}@host/${secret:PASSWORD}" },
        docker: { binds: ["/a:/b", "${secret:DIR}:/c"], privileged: true },
      },
      { CLAUDE_TOKEN: "sk-1", PASSWORD: "hunter2", DIR: "/srv" },
    );
    assert.deepEqual(result, {
      oauth: { accessToken: "sk-1", expiresAt: 5 },
      env: { URL: "https://user:hunter2@host/hunter2" },
      docker: { binds: ["/a:/b", "/srv:/c"], privileged: true },
    });
    assert.deepEqual(warnings, []);
  });

  it("warns once per missing secret and substitutes an empty string", () => {
    const { result, warnings } = substitute(
      { a: "${secret:MISSING}", b: "x-${secret:MISSING}-y", c: "${secret:toString}" },
      {},
    );
    assert.deepEqual(result, { a: "", b: "x--y", c: "" });
    assert.equal(warnings.length, 2);
    assert.match(warnings[0], /"MISSING"/);
    assert.match(warnings[1], /"toString"/);
  });
});

describe("loadSecrets", () => {
  const dir = mkdtempSync(join(tmpdir(), "crc-secrets-"));

  it("reads the file named by CRC_SECRETS_PATH", async () => {
    const path = join(dir, "secrets.json");
    writeFileSync(path, JSON.stringify({ A: "1" }));
    assert.deepEqual(await loadSecrets({ CRC_SECRETS_PATH: path }), { A: "1" });
  });

  it("rejects an explicitly configured file that does not exist", async () => {
    await assert.rejects(loadSecrets({ CRC_SECRETS_PATH: join(dir, "absent.json") }), /ENOENT/);
  });

  it("rejects non-string secret values", async () => {
    const path = join(dir, "bad.json");
    writeFileSync(path, JSON.stringify({ A: 1 }));
    await assert.rejects(loadSecrets({ CRC_SECRETS_PATH: path }));
  });
});

describe("mergeToken", () => {
  it("uses the merge token when it is set", () => {
    assert.deepEqual(
      mergeToken({ GITHUB_TOKEN: "agent", GITHUB_MERGE_TOKEN: "merge" }, "GITHUB_TOKEN", "GITHUB_MERGE_TOKEN"),
      { envName: "GITHUB_MERGE_TOKEN", value: "merge" },
    );
  });

  it("falls back to the agent token when the merge token is unset or empty", () => {
    for (const env of [{ GITHUB_TOKEN: "agent" }, { GITHUB_TOKEN: "agent", GITHUB_MERGE_TOKEN: "" }]) {
      assert.deepEqual(mergeToken(env, "GITHUB_TOKEN", "GITHUB_MERGE_TOKEN"), {
        envName: "GITHUB_TOKEN",
        value: "agent",
      });
    }
  });
});

describe("agentToken", () => {
  it("reads the named variable", () => {
    assert.deepEqual(agentToken({ GITLAB_TOKEN: "agent" }, "GITLAB_TOKEN"), { envName: "GITLAB_TOKEN", value: "agent" });
    assert.deepEqual(agentToken({}, "GITLAB_TOKEN"), { envName: "GITLAB_TOKEN", value: "" });
  });
});

describe("validateEnvironment", () => {
  function warnings(env: Record<string, string>): string[] {
    const warn = mock.method(console, "warn", () => {});
    try {
      validateEnvironment(env);
      return warn.mock.calls.map((call) => String(call.arguments[0]));
    } finally {
      warn.mock.restore();
    }
  }

  it("requires GITHUB_TOKEN", () => {
    assert.throws(() => validateEnvironment({}), /^Error: Missing required environment variables: GITHUB_TOKEN$/);
  });

  it("accepts distinct merge tokens without warning", () => {
    assert.deepEqual(
      warnings({ GITHUB_TOKEN: "a", GITHUB_MERGE_TOKEN: "b", GITLAB_TOKEN: "c", GITLAB_MERGE_TOKEN: "d" }),
      [],
    );
  });

  it("throws when GITHUB_MERGE_TOKEN equals GITHUB_TOKEN", () => {
    assert.throws(
      () => validateEnvironment({ GITHUB_TOKEN: "same", GITHUB_MERGE_TOKEN: "same" }),
      /^Error: GITHUB_MERGE_TOKEN must differ from GITHUB_TOKEN/,
    );
  });

  it("throws when GITLAB_MERGE_TOKEN equals GITLAB_TOKEN", () => {
    assert.throws(
      () => validateEnvironment({ GITHUB_TOKEN: "a", GITHUB_MERGE_TOKEN: "b", GITLAB_TOKEN: "same", GITLAB_MERGE_TOKEN: "same" }),
      /^Error: GITLAB_MERGE_TOKEN must differ from GITLAB_TOKEN/,
    );
  });

  it("throws when a merge token is set without its agent token", () => {
    assert.throws(
      () => validateEnvironment({ GITHUB_TOKEN: "a", GITHUB_MERGE_TOKEN: "b", GITLAB_MERGE_TOKEN: "d" }),
      /^Error: GITLAB_MERGE_TOKEN is set but GITLAB_TOKEN is not\.$/,
    );
  });

  it("warns once per configured forge whose merge token is unset", () => {
    const github = warnings({ GITHUB_TOKEN: "a" });
    assert.equal(github.length, 1);
    assert.match(github[0], /^GITHUB_MERGE_TOKEN is not set/);

    const both = warnings({ GITHUB_TOKEN: "a", GITLAB_TOKEN: "c" });
    assert.equal(both.length, 2);
    assert.match(both[1], /^GITLAB_MERGE_TOKEN is not set/);
  });
});
