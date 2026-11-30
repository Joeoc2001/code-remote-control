import { describe, it } from "node:test";
import assert from "node:assert/strict";
import { stubFetch, writeTestConfig, type Route } from "../testing/forge-fetch.js";

process.env.GITHUB_TOKEN = "gh-agent";
process.env.GITHUB_MERGE_TOKEN = "gh-merge";
process.env.GITLAB_TOKEN = "gl-agent";
process.env.GITLAB_MERGE_TOKEN = "gl-merge";
process.env.CRC_CONFIG_PATH = writeTestConfig({ gitlab_url: "https://gitlab.test" });

const github = await import("./github.js");
const gitlab = await import("./gitlab.js");
const { getForge } = await import("./index.js");

function approvalNode(number: number, reviews: Array<{ login: string; state?: string; submittedAt?: string }>, overrides = {}) {
  return {
    number,
    url: `https://github.com/acme/widgets/pull/${number}`,
    isCrossRepository: false,
    headRefOid: `head-${number}`,
    latestOpinionatedReviews: {
      nodes: reviews.map((review) => ({
        state: review.state ?? "APPROVED",
        submittedAt: review.submittedAt ?? "2026-03-01T12:00:00Z",
        author: { login: review.login },
      })),
    },
    ...overrides,
  };
}

function githubRoutes(pages: Array<ReturnType<typeof approvalNode>[]>): Route[] {
  return [
    (request) => {
      if (request.url !== "https://api.github.com/graphql") return null;
      const { query, variables } = request.body as { query: string; variables: { cursor: string | null } };
      if (query.includes("viewer { login }")) return { json: { data: { viewer: { login: "crc-bot" } } } };
      const index = variables.cursor === null ? 0 : Number(variables.cursor);
      const hasNextPage = index + 1 < pages.length;
      return {
        json: {
          data: {
            repository: {
              pullRequests: {
                pageInfo: { hasNextPage, endCursor: hasNextPage ? String(index + 1) : null },
                nodes: pages[index],
              },
            },
          },
        },
      };
    },
  ];
}

describe("GitHub approval listing", () => {
  it("is what the GitHub forge exposes as listApprovals", () => {
    assert.equal(getForge("github").listApprovals, github.fetchPullRequestApprovals);
  });

  it("reports head, fork flag and latest human approval for the wanted pull requests only", async () => {
    stubFetch(
      githubRoutes([
        [
          approvalNode(12, [
            { login: "alice", submittedAt: "2026-03-01T12:00:00Z" },
            { login: "bob", submittedAt: "2026-03-02T09:00:00Z" },
          ]),
          approvalNode(13, [{ login: "crc-bot" }]),
          approvalNode(14, [{ login: "alice", state: "CHANGES_REQUESTED" }], { isCrossRepository: true }),
          approvalNode(99, [{ login: "alice" }]),
        ],
      ]),
    );

    assert.deepEqual(await github.fetchPullRequestApprovals("acme/widgets", ["12", "13", "14", "15"]), [
      { id: "12", reference: "#12", headSha: "head-12", fromFork: false, humanApprovedAt: "2026-03-02T09:00:00Z" },
      { id: "13", reference: "#13", headSha: "head-13", fromFork: false, humanApprovedAt: null },
      { id: "14", reference: "#14", headSha: "head-14", fromFork: true, humanApprovedAt: null },
    ]);
  });

  it("follows pagination with one slim query per page and nothing else", async () => {
    const requests = stubFetch(githubRoutes([[approvalNode(12, [])], [approvalNode(13, [{ login: "alice" }])]]));

    const approvals = await github.fetchPullRequestApprovals("acme/widgets", ["12", "13"]);

    assert.deepEqual(approvals.map((approval) => approval.id), ["12", "13"]);
    const queries = requests
      .map((request) => (request.body as { query: string }).query)
      .filter((query) => !query.includes("viewer { login }"));
    assert.deepEqual(queries, [github.PULL_REQUEST_APPROVALS_QUERY, github.PULL_REQUEST_APPROVALS_QUERY]);
    assert.ok(requests.every((request) => request.url === "https://api.github.com/graphql"));
  });

  it("asks only for what an approval needs", () => {
    const query = github.PULL_REQUEST_APPROVALS_QUERY;
    for (const field of ["number", "headRefOid", "isCrossRepository", "latestOpinionatedReviews"]) {
      assert.ok(query.includes(field), field);
    }
    for (const field of ["reviewThreads", "comments", "statusCheckRollup", "mergeable", "body"]) {
      assert.ok(!query.includes(field), field);
    }
    assert.match(query, /pullRequests\(states: OPEN, first: 100,/);
    assert.match(query, /latestOpinionatedReviews\(first: 100\)/);
  });

  it("fails loudly when the repository does not exist", async () => {
    stubFetch([
      (request) => {
        const { query } = request.body as { query: string };
        if (query.includes("viewer { login }")) return { json: { data: { viewer: { login: "crc-bot" } } } };
        return { json: { data: { repository: null } } };
      },
    ]);
    await assert.rejects(github.fetchPullRequestApprovals("acme/missing", ["12"]), /GitHub repository not found: acme\/missing/);
  });
});

describe("GitLab approval listing", () => {
  const project = "https://gitlab.test/api/v4/projects/acme%2Fwidgets";
  const listed = [
    { iid: 5, sha: "head-5", source_project_id: 1, target_project_id: 1 },
    { iid: 6, sha: "head-6", source_project_id: 2, target_project_id: 1 },
    { iid: 7, sha: "head-7", source_project_id: 1, target_project_id: 1 },
  ];
  const routes: Route[] = [
    (request) => (request.url === "https://gitlab.test/api/v4/user" ? { json: { username: "crc-bot" } } : null),
    (request) => (request.url.startsWith(`${project}/merge_requests?state=opened`) ? { json: listed } : null),
    (request) =>
      request.url === `${project}/merge_requests/5/approvals`
        ? {
            json: {
              approved_by: [
                { user: { username: "crc-bot" }, approved_at: "2026-03-03T12:00:00Z" },
                { user: { username: "alice" }, approved_at: "2026-03-01T12:00:00Z" },
              ],
            },
          }
        : null,
    (request) => (request.url === `${project}/merge_requests/6/approvals` ? { json: { approved_by: [] } } : null),
  ];

  it("is what the GitLab forge exposes as listApprovals", () => {
    assert.equal(getForge("gitlab").listApprovals, gitlab.fetchMergeRequestApprovals);
  });

  it("reads heads from the list endpoint and fetches approvals only for the wanted merge requests", async () => {
    const requests = stubFetch(routes);

    assert.deepEqual(await gitlab.fetchMergeRequestApprovals("acme/widgets", ["5", "6", "8"]), [
      { id: "5", reference: "!5", headSha: "head-5", fromFork: false, humanApprovedAt: "2026-03-01T12:00:00Z" },
      { id: "6", reference: "!6", headSha: "head-6", fromFork: true, humanApprovedAt: null },
    ]);

    const paths = requests.map((request) => request.url.replace("https://gitlab.test/api/v4", "")).sort();
    assert.deepEqual(paths, [
      "/projects/acme%2Fwidgets/merge_requests/5/approvals",
      "/projects/acme%2Fwidgets/merge_requests/6/approvals",
      "/projects/acme%2Fwidgets/merge_requests?state=opened&per_page=100&page=1",
      "/user",
    ]);
    assert.ok(requests.every((request) => request.token === "gl-agent"));
  });

  it("makes no approval requests when none of the open merge requests is wanted", async () => {
    const requests = stubFetch(routes);

    assert.deepEqual(await gitlab.fetchMergeRequestApprovals("acme/widgets", ["42"]), []);
    assert.equal(requests.length, 1);
  });
});
