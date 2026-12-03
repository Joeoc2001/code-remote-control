import { describe, it } from "node:test";
import assert from "node:assert/strict";
import { stubFetch, writeTestConfig, type Route } from "../testing/forge-fetch.js";

process.env.GITHUB_TOKEN = "gh-agent";
process.env.GITHUB_MERGE_TOKEN = "gh-merge";
process.env.GITLAB_TOKEN = "gl-agent";
process.env.GITLAB_MERGE_TOKEN = "gl-merge";
process.env.CRC_CONFIG_PATH = writeTestConfig({ gitlab_url: "https://gitlab.test", merge_method: "squash" });

const github = await import("./github.js");
const gitlab = await import("./gitlab.js");
const { getForge } = await import("./index.js");

const REPO = "https://api.github.com/repos/acme/widgets";

function commitRoute(trees: Record<string, string | null>): Route {
  return (request) => {
    const sha = request.url.startsWith(`${REPO}/git/commits/`) ? request.url.slice(`${REPO}/git/commits/`.length) : null;
    if (request.method !== "GET" || sha === null || !(sha in trees)) return null;
    return { json: trees[sha] === null ? { sha } : { sha, tree: { sha: trees[sha] } } };
  };
}

function pullRequestRoute(heads: string[], branch = "feature/widgets"): Route {
  let fetches = 0;
  return (request) => {
    if (request.method !== "GET" || request.url !== `${REPO}/pulls/12`) return null;
    const sha = heads[Math.min(fetches, heads.length - 1)];
    fetches += 1;
    return { json: { number: 12, title: "Add widgets", head: { ref: branch, sha } } };
  };
}

const createCommitRoute: Route = (request) =>
  request.method === "POST" && request.url === `${REPO}/git/commits` ? { json: { sha: "restacked-sha" } } : null;

const updateRefRoute: Route = (request) =>
  request.method === "PATCH" && request.url.startsWith(`${REPO}/git/refs/heads/`) ? { json: {} } : null;

describe("GitHub content identity", () => {
  it("treats two commits with the same tree as the same content", async () => {
    const requests = stubFetch([commitRoute({ "squash-sha": "tree-1", "head-sha": "tree-1" })]);

    assert.equal(await github.haveSameGitHubTree("acme/widgets", "squash-sha", "head-sha"), true);
    assert.deepEqual(
      requests.map(({ method, url, token }) => [method, url, token]),
      [
        ["GET", `${REPO}/git/commits/squash-sha`, "gh-agent"],
        ["GET", `${REPO}/git/commits/head-sha`, "gh-agent"],
      ],
    );
  });

  it("tells two commits with different trees apart", async () => {
    stubFetch([commitRoute({ "squash-sha": "tree-1", "head-sha": "tree-2" })]);
    assert.equal(await github.haveSameGitHubTree("acme/widgets", "squash-sha", "head-sha"), false);
  });

  it("fails loudly on a commit that reports no tree", async () => {
    stubFetch([commitRoute({ "squash-sha": "tree-1", "head-sha": null })]);
    await assert.rejects(
      github.haveSameGitHubTree("acme/widgets", "squash-sha", "head-sha"),
      /GitHub commit acme\/widgets@head-sha reported no tree sha/,
    );
  });

  it("fails loudly when a commit cannot be fetched", async () => {
    stubFetch([() => ({ status: 404, text: "Not Found" })]);
    await assert.rejects(github.haveSameGitHubTree("acme/widgets", "a", "b"), /GitHub API error \(using GITHUB_TOKEN\): 404/);
  });

  it("is what the GitHub forge exposes", () => {
    assert.equal(getForge("github").haveSameTree, github.haveSameGitHubTree);
    assert.equal(getForge("github").restackOnto, github.restackPullRequestOnto);
  });
});

describe("GitHub restack", () => {
  const target = { headSha: "head-sha", ontoSha: "main-sha" };

  it("puts the head's tree in one commit on the new base and force-moves the branch to it with the agent token", async () => {
    const requests = stubFetch([
      pullRequestRoute(["head-sha"]),
      commitRoute({ "head-sha": "tree-1" }),
      createCommitRoute,
      updateRefRoute,
    ]);

    assert.equal(await github.restackPullRequestOnto("acme/widgets", "12", target), "restacked-sha");
    assert.deepEqual(requests, [
      { method: "GET", url: `${REPO}/pulls/12`, token: "gh-agent", body: undefined },
      { method: "GET", url: `${REPO}/git/commits/head-sha`, token: "gh-agent", body: undefined },
      {
        method: "POST",
        url: `${REPO}/git/commits`,
        token: "gh-agent",
        body: { message: "Add widgets", tree: "tree-1", parents: ["main-sha"] },
      },
      { method: "GET", url: `${REPO}/pulls/12`, token: "gh-agent", body: undefined },
      {
        method: "PATCH",
        url: `${REPO}/git/refs/heads/feature/widgets`,
        token: "gh-agent",
        body: { sha: "restacked-sha", force: true },
      },
    ]);
  });

  it("escapes each segment of the branch name in the ref it updates", async () => {
    const requests = stubFetch([
      pullRequestRoute(["head-sha"], "fix/100%#done"),
      commitRoute({ "head-sha": "tree-1" }),
      createCommitRoute,
      updateRefRoute,
    ]);

    await github.restackPullRequestOnto("acme/widgets", "12", target);
    assert.equal(requests.at(-1)?.url, `${REPO}/git/refs/heads/fix/100%25%23done`);
  });

  it("refuses to restack a pull request that is no longer at the expected head, before creating anything", async () => {
    const requests = stubFetch([pullRequestRoute(["pushed-sha"])]);

    await assert.rejects(
      github.restackPullRequestOnto("acme/widgets", "12", target),
      /acme\/widgets#12 moved from head-sha to pushed-sha while it was being restacked onto main-sha/,
    );
    assert.deepEqual(requests.map(({ method }) => method), ["GET"]);
  });

  it("leaves the branch alone when its head moved while the commit was being created", async () => {
    const requests = stubFetch([
      pullRequestRoute(["head-sha", "pushed-sha"]),
      commitRoute({ "head-sha": "tree-1" }),
      createCommitRoute,
      updateRefRoute,
    ]);

    await assert.rejects(
      github.restackPullRequestOnto("acme/widgets", "12", target),
      /acme\/widgets#12 moved from head-sha to pushed-sha while it was being restacked onto main-sha/,
    );
    assert.deepEqual(requests.map(({ method }) => method), ["GET", "GET", "POST", "GET"]);
  });

  it("fails loudly when GitHub reports no sha for the commit it created", async () => {
    const requests = stubFetch([
      pullRequestRoute(["head-sha"]),
      commitRoute({ "head-sha": "tree-1" }),
      (request) => (request.method === "POST" ? { json: {} } : null),
      updateRefRoute,
    ]);

    await assert.rejects(github.restackPullRequestOnto("acme/widgets", "12", target), /without reporting its sha/);
    assert.equal(requests.some(({ method }) => method === "PATCH"), false);
  });

  it("surfaces a refused branch update", async () => {
    stubFetch([
      pullRequestRoute(["head-sha"]),
      commitRoute({ "head-sha": "tree-1" }),
      createCommitRoute,
      () => ({ status: 422, text: "protected branch" }),
    ]);

    await assert.rejects(
      github.restackPullRequestOnto("acme/widgets", "12", target),
      /GitHub API error \(using GITHUB_TOKEN\): 422 Error: protected branch/,
    );
  });
});

describe("GitLab content identity", () => {
  const COMPARE = "https://gitlab.test/api/v4/projects/acme%2Fwidgets/repository/compare?from=squash-sha&to=head-sha&straight=true";

  it("treats two commits with no straight diff between them as the same content", async () => {
    const requests = stubFetch([() => ({ json: { commits: [{ id: "x" }], diffs: [], compare_timeout: false } })]);

    assert.equal(await gitlab.haveSameGitLabTree("acme/widgets", "squash-sha", "head-sha"), true);
    assert.deepEqual(requests, [{ method: "GET", url: COMPARE, token: "gl-agent", body: undefined }]);
  });

  it("tells two commits with a diff between them apart", async () => {
    stubFetch([() => ({ json: { diffs: [{ old_path: "a", new_path: "a", diff: "@@" }], compare_timeout: false } })]);
    assert.equal(await gitlab.haveSameGitLabTree("acme/widgets", "squash-sha", "head-sha"), false);
  });

  it("does not trust an empty diff list from a comparison that timed out", async () => {
    stubFetch([() => ({ json: { diffs: [], compare_timeout: true } })]);
    assert.equal(await gitlab.haveSameGitLabTree("acme/widgets", "squash-sha", "head-sha"), false);
  });

  for (const malformed of [{}, { diffs: [] }, { compare_timeout: false }, { diffs: null, compare_timeout: false }]) {
    it(`fails loudly on a comparison shaped like ${JSON.stringify(malformed)}`, async () => {
      stubFetch([() => ({ json: malformed })]);
      await assert.rejects(
        gitlab.haveSameGitLabTree("acme/widgets", "squash-sha", "head-sha"),
        /GitLab comparison of acme\/widgets squash-sha\.\.head-sha reported no diffs or compare_timeout/,
      );
    });
  }

  it("is what the GitLab forge exposes", () => {
    assert.equal(getForge("gitlab").haveSameTree, gitlab.haveSameGitLabTree);
    assert.equal(getForge("gitlab").restackOnto, gitlab.restackMergeRequestOnto);
  });
});

describe("GitLab restack", () => {
  it("throws without touching the forge, because GitLab cannot create a commit from an existing tree", async () => {
    const requests = stubFetch([]);

    await assert.rejects(
      gitlab.restackMergeRequestOnto("acme/widgets", "5", { headSha: "head-sha", ontoSha: "main-sha" }),
      /GitLab cannot restack acme\/widgets!5 from head-sha onto main-sha/,
    );
    assert.deepEqual(requests, []);
  });
});
