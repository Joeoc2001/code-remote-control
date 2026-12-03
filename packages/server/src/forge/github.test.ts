import { describe, it } from "node:test";
import assert from "node:assert/strict";
import {
  mapGitHubCiState,
  mapGitHubState,
  mapPullRequestNode,
  PULL_REQUEST_APPROVALS_QUERY,
  PULL_REQUEST_QUERY,
  PULL_REQUESTS_QUERY,
  type GitHubPullRequestNode,
} from "./github.js";

function makeNode(overrides: Partial<GitHubPullRequestNode> = {}): GitHubPullRequestNode {
  return {
    number: 12,
    title: "Add widgets",
    url: "https://github.com/acme/widgets/pull/12",
    body: "body",
    state: "OPEN",
    headRefName: "feature/widgets",
    baseRefName: "main",
    isCrossRepository: false,
    headRefOid: "abc123",
    mergeable: "MERGEABLE",
    mergeStateStatus: "CLEAN",
    viewerCanUpdateBranch: false,
    commits: { nodes: [{ commit: { statusCheckRollup: { state: "SUCCESS" } } }] },
    comments: { nodes: [] },
    reviews: { nodes: [] },
    reviewThreads: { nodes: [] },
    latestOpinionatedReviews: { nodes: [] },
    ...overrides,
  };
}

describe("mapGitHubCiState", () => {
  it("maps rollup states to CI states", () => {
    assert.equal(mapGitHubCiState(null), "none");
    assert.equal(mapGitHubCiState("SUCCESS"), "success");
    assert.equal(mapGitHubCiState("FAILURE"), "failed");
    assert.equal(mapGitHubCiState("ERROR"), "failed");
    assert.equal(mapGitHubCiState("PENDING"), "running");
    assert.equal(mapGitHubCiState("EXPECTED"), "running");
  });

  it("throws on an unknown rollup state", () => {
    assert.throws(() => mapGitHubCiState("SOMETHING_NEW"));
  });
});

describe("mapGitHubState", () => {
  it("maps pull request states", () => {
    assert.equal(mapGitHubState("OPEN"), "open");
    assert.equal(mapGitHubState("MERGED"), "merged");
    assert.equal(mapGitHubState("CLOSED"), "closed");
  });
});

describe("mapPullRequestNode", () => {
  it("maps a clean, green, reviewed pull request", () => {
    const item = mapPullRequestNode(makeNode(), "bot-login");
    assert.deepEqual(item, {
      id: "12",
      reference: "#12",
      title: "Add widgets",
      url: "https://github.com/acme/widgets/pull/12",
      body: "body",
      kind: "pull_request",
      state: "open",
      sourceBranch: "feature/widgets",
      targetBranch: "main",
      fromFork: false,
      headSha: "abc123",
      ciState: "success",
      hasConflicts: false,
      needsRebase: false,
      mergeStateKnown: true,
      rebaseInProgress: false,
      rebaseError: null,
      humanApprovedAt: null,
      hasUnresolvedComments: false,
      hasPlaceholderComment: false,
    });
  });

  it("detects conflicts, divergence, and unresolved threads", () => {
    const item = mapPullRequestNode(
      makeNode({
        mergeable: "CONFLICTING",
        mergeStateStatus: "DIRTY",
        reviewThreads: {
          nodes: [
            { isResolved: true, comments: { nodes: [{ body: "looks good" }] } },
            { isResolved: false, comments: { nodes: [{ body: "please rename this" }] } },
          ],
        },
      }),
      "bot-login",
    );
    assert.equal(item.hasConflicts, true);
    assert.equal(item.needsRebase, false);
    assert.equal(item.hasUnresolvedComments, true);
  });

  it("maps the head branch and flags pull requests from forks", () => {
    const item = mapPullRequestNode(makeNode({ headRefName: "fix/thing", isCrossRepository: true }), "bot-login");
    assert.equal(item.sourceBranch, "fix/thing");
    assert.equal(item.fromFork, true);
  });

  it("requests the head branch and fork flag in both pull request queries", () => {
    for (const query of [PULL_REQUEST_QUERY, PULL_REQUESTS_QUERY]) {
      assert.match(query, /headRefName/);
      assert.match(query, /isCrossRepository/);
    }
  });

  it("flags a PR behind its base branch as needing rebase", () => {
    const item = mapPullRequestNode(makeNode({ mergeStateStatus: "BEHIND" }), "bot-login");
    assert.equal(item.needsRebase, true);
    assert.equal(item.hasConflicts, false);
  });

  it("flags a behind PR as needing rebase even when protection reports BLOCKED instead of BEHIND", () => {
    const item = mapPullRequestNode(
      makeNode({ mergeStateStatus: "BLOCKED", viewerCanUpdateBranch: true }),
      "bot-login",
    );
    assert.equal(item.needsRebase, true);
    assert.equal(item.hasConflicts, false);
  });

  it("flags a behind PR as needing rebase even when it reports CLEAN without strict protection", () => {
    const item = mapPullRequestNode(
      makeNode({ mergeStateStatus: "CLEAN", viewerCanUpdateBranch: true }),
      "bot-login",
    );
    assert.equal(item.needsRebase, true);
  });

  it("treats UNKNOWN mergeability as unsettled, never as clean", () => {
    assert.equal(mapPullRequestNode(makeNode({ mergeable: "UNKNOWN" }), "bot-login").mergeStateKnown, false);
    assert.equal(
      mapPullRequestNode(makeNode({ mergeStateStatus: "UNKNOWN" }), "bot-login").mergeStateKnown,
      false,
    );
  });

  it("maps a missing status check rollup to ciState none", () => {
    const item = mapPullRequestNode(
      makeNode({ commits: { nodes: [{ commit: { statusCheckRollup: null } }] } }),
      "bot-login",
    );
    assert.equal(item.ciState, "none");
  });

  it("counts an approval only when it is not from the token's own account", () => {
    const selfApproved = makeNode({
      latestOpinionatedReviews: {
        nodes: [{ state: "APPROVED", submittedAt: "2026-03-01T12:00:00Z", author: { login: "bot-login" } }],
      },
    });
    assert.equal(mapPullRequestNode(selfApproved, "bot-login").humanApprovedAt, null);

    const humanApproved = makeNode({
      latestOpinionatedReviews: {
        nodes: [
          { state: "CHANGES_REQUESTED", submittedAt: "2026-03-01T13:00:00Z", author: { login: "reviewer" } },
          { state: "APPROVED", submittedAt: "2026-03-01T12:00:00Z", author: { login: "human" } },
        ],
      },
    });
    assert.equal(mapPullRequestNode(humanApproved, "bot-login").humanApprovedAt, "2026-03-01T12:00:00Z");

    const ghostApproved = makeNode({
      latestOpinionatedReviews: { nodes: [{ state: "APPROVED", submittedAt: "2026-03-01T12:00:00Z", author: null }] },
    });
    assert.equal(mapPullRequestNode(ghostApproved, "bot-login").humanApprovedAt, null);
  });

  it("reports the latest of several human approvals", () => {
    const node = makeNode({
      latestOpinionatedReviews: {
        nodes: [
          { state: "APPROVED", submittedAt: "2026-03-01T12:00:00Z", author: { login: "alice" } },
          { state: "APPROVED", submittedAt: "2026-03-02T09:00:00Z", author: { login: "bob" } },
          { state: "APPROVED", submittedAt: "2026-03-01T18:00:00Z", author: { login: "carol" } },
        ],
      },
    });
    assert.equal(mapPullRequestNode(node, "bot-login").humanApprovedAt, "2026-03-02T09:00:00Z");
  });

  it("flags a plain pull request comment whose whole body is a stdin placeholder", () => {
    const item = mapPullRequestNode(
      makeNode({ comments: { nodes: [{ body: "Looks good" }, { body: "@-" }] } }),
      "bot-login",
    );
    assert.equal(item.hasPlaceholderComment, true);
  });

  it("flags a review summary whose whole body is a stdin placeholder", () => {
    const item = mapPullRequestNode(
      makeNode({ reviews: { nodes: [{ body: "" }, { body: "@-" }] } }),
      "bot-login",
    );
    assert.equal(item.hasPlaceholderComment, true);
  });

  it("does not mistake an approval with no summary text for a placeholder", () => {
    const item = mapPullRequestNode(makeNode({ reviews: { nodes: [{ body: "" }] } }), "bot-login");
    assert.equal(item.hasPlaceholderComment, false);
  });

  it("flags a review thread comment whose whole body is a stdin placeholder", () => {
    const item = mapPullRequestNode(
      makeNode({
        reviewThreads: {
          nodes: [{ isResolved: false, comments: { nodes: [{ body: "rename this" }, { body: "-" }] } }],
        },
      }),
      "bot-login",
    );
    assert.equal(item.hasPlaceholderComment, true);
  });

  it("leaves real comments unflagged", () => {
    const item = mapPullRequestNode(
      makeNode({
        comments: { nodes: [{ body: "Pass the body with `@-` only to `gh api`" }] },
        reviewThreads: {
          nodes: [{ isResolved: false, comments: { nodes: [{ body: "- rename this\n- and this" }] } }],
        },
      }),
      "bot-login",
    );
    assert.equal(item.hasPlaceholderComment, false);
  });
});

const GITHUB_MAX_QUERY_NODES = 500_000;

function countRequestedNodes(query: string): number {
  const multipliers: number[] = [1];
  let pending = 1;
  let total = 0;
  const tokens = query.matchAll(/\((?:[^()]*\b(?:first|last):\s*(\d+))?[^()]*\)|[{}]/g);
  for (const token of tokens) {
    if (token[0] === "{") {
      multipliers.push(multipliers[multipliers.length - 1] * pending);
      pending = 1;
    } else if (token[0] === "}") {
      multipliers.pop();
    } else if (token[1] !== undefined) {
      pending = Number(token[1]);
      total += multipliers[multipliers.length - 1] * pending;
    }
  }
  return total;
}

describe("GitHub GraphQL queries", () => {
  it("counts nested connection nodes the way GitHub does", () => {
    assert.equal(countRequestedNodes(`query { a(first: 10) { nodes { b(last: 20) { nodes { c } } } } }`), 210);
  });

  it("keep the pull request list within GitHub's node limit", () => {
    assert.ok(countRequestedNodes(PULL_REQUESTS_QUERY) < GITHUB_MAX_QUERY_NODES);
  });

  it("keep the single pull request lookup within GitHub's node limit", () => {
    assert.ok(countRequestedNodes(PULL_REQUEST_QUERY) < GITHUB_MAX_QUERY_NODES);
  });

  it("keep the approval poll within GitHub's node limit, and far cheaper than the full list", () => {
    assert.ok(countRequestedNodes(PULL_REQUEST_APPROVALS_QUERY) < GITHUB_MAX_QUERY_NODES);
    assert.ok(countRequestedNodes(PULL_REQUEST_APPROVALS_QUERY) * 10 < countRequestedNodes(PULL_REQUESTS_QUERY));
  });
});
