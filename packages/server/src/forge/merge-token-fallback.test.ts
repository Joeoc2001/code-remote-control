import { describe, it } from "node:test";
import assert from "node:assert/strict";
import { stubFetch, writeTestConfig } from "../testing/forge-fetch.js";

process.env.GITHUB_TOKEN = "gh-agent";
process.env.GITLAB_TOKEN = "gl-agent";
delete process.env.GITHUB_MERGE_TOKEN;
delete process.env.GITLAB_MERGE_TOKEN;
process.env.CRC_CONFIG_PATH = writeTestConfig({ gitlab_url: "https://gitlab.test" });

const github = await import("./github.js");
const gitlab = await import("./gitlab.js");
const { buildContainerEnv } = await import("../docker.js");

describe("merging without merge tokens set", () => {
  it("merges a GitHub pull request with GITHUB_TOKEN", async () => {
    const requests = stubFetch([() => ({ json: { merged: true, sha: "merge-sha" } })]);
    await github.mergePullRequest("acme/widgets", "12");
    assert.deepEqual(requests, [
      {
        method: "PUT",
        url: "https://api.github.com/repos/acme/widgets/pulls/12/merge",
        token: "gh-agent",
        body: { merge_method: "merge" },
      },
    ]);
  });

  it("merges a GitLab merge request with GITLAB_TOKEN", async () => {
    const requests = stubFetch([() => ({ json: { merge_commit_sha: "merge-sha" } })]);
    await gitlab.mergeMergeRequest("acme/widgets", "5");
    assert.deepEqual(requests, [
      {
        method: "PUT",
        url: "https://gitlab.test/api/v4/projects/acme%2Fwidgets/merge_requests/5/merge",
        token: "gl-agent",
        body: undefined,
      },
    ]);
  });

  it("approves with the agent token when no merge token is set", async () => {
    const requests = stubFetch([() => ({ json: {} })]);
    await github.approvePullRequest("acme/widgets", "12", "def456");
    await gitlab.approveMergeRequest("acme/widgets", "5", "def456");
    assert.deepEqual(
      requests.map(({ url, token }) => ({ url, token })),
      [
        { url: "https://api.github.com/repos/acme/widgets/pulls/12/reviews", token: "gh-agent" },
        { url: "https://gitlab.test/api/v4/projects/acme%2Fwidgets/merge_requests/5/approve", token: "gl-agent" },
      ],
    );
  });

  it("names the agent token in a refused merge's error", async () => {
    stubFetch([() => ({ status: 405, text: "protected branch" })]);
    await assert.rejects(github.mergePullRequest("acme/widgets", "12"), /\(using GITHUB_TOKEN\): 405/);
    await assert.rejects(gitlab.mergeMergeRequest("acme/widgets", "5"), /\(using GITLAB_TOKEN\): 405/);
  });

  it("still passes the agent token to containers", () => {
    const env = buildContainerEnv({
      repoUrl: "https://github.com/acme/widgets.git",
      repoSource: "github",
      gitlabUrl: "https://gitlab.test",
      gitUsername: "bot",
      gitEmail: "bot@example.com",
      initialPrompt: undefined,
      agent: "claude" as const,
      harnessEnv: {},
      configEnv: undefined,
    });
    assert.ok(env.includes("GITHUB_TOKEN=gh-agent"));
  });

  it("tells containers which tmux session the server pokes", () => {
    const env = buildContainerEnv({
      repoUrl: "https://github.com/acme/widgets.git",
      repoSource: "github",
      gitlabUrl: "https://gitlab.test",
      gitUsername: "bot",
      gitEmail: "bot@example.com",
      initialPrompt: undefined,
      agent: "claude" as const,
      harnessEnv: {},
      configEnv: undefined,
    });
    assert.ok(env.includes("CRC_TMUX_SESSION=crc"));
  });
});

describe("release-candidate stack forge calls", () => {
  it("retargets a GitHub pull request", async () => {
    const requests = stubFetch([() => ({ json: {} })]);
    await github.retargetPullRequest("acme/widgets", "12", "feature-11");
    assert.deepEqual(requests, [
      {
        method: "PATCH",
        url: "https://api.github.com/repos/acme/widgets/pulls/12",
        token: "gh-agent",
        body: { base: "feature-11" },
      },
    ]);
  });

  it("retargets a GitLab merge request", async () => {
    const requests = stubFetch([() => ({ json: {} })]);
    await gitlab.retargetMergeRequest("acme/widgets", "5", "feature-4");
    assert.deepEqual(requests, [
      {
        method: "PUT",
        url: "https://gitlab.test/api/v4/projects/acme%2Fwidgets/merge_requests/5",
        token: "gl-agent",
        body: { target_branch: "feature-4" },
      },
    ]);
  });

  it("reads the default branch and a branch tip from GitHub", async () => {
    const requests = stubFetch([
      (request) => (request.url.endsWith("/branches/release%2F1") ? { json: { commit: { sha: "tip-sha" } } } : null),
      () => ({ json: { default_branch: "trunk" } }),
    ]);
    assert.equal(await github.fetchGitHubDefaultBranch("acme/widgets"), "trunk");
    assert.equal(await github.fetchGitHubBranchSha("acme/widgets", "release/1"), "tip-sha");
    assert.deepEqual(requests.map((request) => request.url), [
      "https://api.github.com/repos/acme/widgets",
      "https://api.github.com/repos/acme/widgets/branches/release%2F1",
    ]);
  });

  it("reads the default branch and a branch tip from GitLab", async () => {
    stubFetch([
      (request) =>
        request.url.endsWith("/repository/branches/release%2F1") ? { json: { commit: { id: "tip-sha" } } } : null,
      () => ({ json: { default_branch: "trunk" } }),
    ]);
    assert.equal(await gitlab.fetchGitLabDefaultBranch("acme/widgets"), "trunk");
    assert.equal(await gitlab.fetchGitLabBranchSha("acme/widgets", "release/1"), "tip-sha");
  });

  it("returns the commit a merge produced, and fails loudly when the forge reports none", async () => {
    stubFetch([() => ({ json: { merged: true, sha: "merge-sha" } })]);
    assert.equal(await github.mergePullRequest("acme/widgets", "12"), "merge-sha");
    stubFetch([() => ({ json: { squash_commit_sha: "squash-sha", sha: "head-sha" } })]);
    assert.equal(await gitlab.mergeMergeRequest("acme/widgets", "5"), "squash-sha");
    stubFetch([() => ({ json: {} })]);
    await assert.rejects(gitlab.mergeMergeRequest("acme/widgets", "5"), /without reporting the resulting commit sha/);
  });
});
