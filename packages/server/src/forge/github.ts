import type {
  GitHubRepo,
  RepoReviewRequest,
  RepoWorkItem,
  ReviewRequestCiState,
  ReviewRequestState,
} from "../types.js";
import { GITHUB_AGENT_TOKEN, GITHUB_MERGE_TOKEN, loadConfigurations, type ForgeToken } from "../config.js";
import { hashDiffText } from "./diff-hash.js";
import { isStdinPlaceholderBody } from "./body.js";
import { latestTimestamp } from "./timestamp.js";
import type { RestackTarget, ReviewRequestApproval } from "./index.js";

const MAX_PAGES = 10;
const PULL_REQUESTS_PER_PAGE = 25;
const CACHE_TTL_MS = 5 * 60 * 1000;
const GRAPHQL_ACCEPT = "application/vnd.github.merge-info-preview+json";
const DIFF_TOO_LARGE_STATUS = 406;

let repoCache: { repos: GitHubRepo[]; fetchedAt: number } | null = null;
let viewerLoginPromise: Promise<string> | null = null;
let mergeLoginPromise: Promise<string> | null = null;

export async function fetchRepos(): Promise<GitHubRepo[]> {
  if (repoCache && Date.now() - repoCache.fetchedAt < CACHE_TTL_MS) {
    return repoCache.repos;
  }

  const repos: GitHubRepo[] = [];
  let page = 1;
  const perPage = 100;

  while (page <= MAX_PAGES) {
    const response = await fetch(
      `https://api.github.com/user/repos?per_page=${perPage}&page=${page}&sort=updated`,
      {
        headers: {
          Authorization: `Bearer ${GITHUB_AGENT_TOKEN.value}`,
          Accept: "application/vnd.github.v3+json",
        },
      }
    );

    if (!response.ok) {
      throw new Error(`GitHub API error: ${response.status} ${response.statusText}`);
    }

    const data = (await response.json()) as Array<{
      full_name: string;
      description: string | null;
      private: boolean;
      default_branch: string;
    }>;

    if (data.length === 0) break;

    for (const repo of data) {
      repos.push({
        fullName: repo.full_name,
        description: repo.description,
        private: repo.private,
        defaultBranch: repo.default_branch,
      });
    }

    if (data.length < perPage) break;
    page++;
  }

  repoCache = { repos, fetchedAt: Date.now() };
  return repos;
}

export async function fetchOpenIssues(repoFullName: string): Promise<RepoWorkItem[]> {
  const items: RepoWorkItem[] = [];
  let page = 1;
  const perPage = 100;

  while (page <= MAX_PAGES) {
    const response = await fetch(
      `https://api.github.com/repos/${repoFullName}/issues?state=open&per_page=${perPage}&page=${page}`,
      {
        headers: {
          Authorization: `Bearer ${GITHUB_AGENT_TOKEN.value}`,
          Accept: "application/vnd.github.v3+json",
        },
      },
    );

    if (!response.ok) {
      throw new Error(`GitHub API error: ${response.status} ${response.statusText}`);
    }

    const data = (await response.json()) as Array<{
      number: number;
      title: string;
      html_url: string;
      body: string | null;
      pull_request?: unknown;
    }>;

    if (data.length === 0) break;

    for (const issue of data) {
      if (issue.pull_request) continue;
      items.push({
        id: String(issue.number),
        reference: `#${issue.number}`,
        title: issue.title,
        url: issue.html_url,
        body: issue.body,
        kind: "issue",
      });
    }

    if (data.length < perPage) break;
    page++;
  }

  return items;
}

export interface GitHubPullRequestNode {
  number: number;
  title: string;
  url: string;
  body: string;
  state: "OPEN" | "CLOSED" | "MERGED";
  headRefName: string;
  baseRefName: string;
  isCrossRepository: boolean;
  headRefOid: string;
  mergeable: "MERGEABLE" | "CONFLICTING" | "UNKNOWN";
  mergeStateStatus: string;
  viewerCanUpdateBranch: boolean;
  commits: {
    nodes: Array<{ commit: { statusCheckRollup: { state: string } | null } }>;
  };
  comments: {
    nodes: Array<{ body: string }>;
  };
  reviews: {
    nodes: Array<{ body: string }>;
  };
  reviewThreads: {
    nodes: Array<{ isResolved: boolean; comments: { nodes: Array<{ body: string }> } }>;
  };
  latestOpinionatedReviews: {
    nodes: Array<{ state: string; submittedAt: string | null; author: { login: string } | null }>;
  };
}

export type GitHubApprovalNode = Pick<
  GitHubPullRequestNode,
  "number" | "isCrossRepository" | "headRefOid" | "latestOpinionatedReviews"
>;

const APPROVALS_PER_PAGE = 100;

export const PULL_REQUEST_APPROVALS_QUERY = `
query($owner: String!, $name: String!, $cursor: String) {
  repository(owner: $owner, name: $name) {
    pullRequests(states: OPEN, first: ${APPROVALS_PER_PAGE}, after: $cursor) {
      pageInfo { hasNextPage endCursor }
      nodes {
        number
        isCrossRepository
        headRefOid
        latestOpinionatedReviews(first: 100) {
          nodes { state submittedAt author { login } }
        }
      }
    }
  }
}`;

const PULL_REQUEST_FIELDS = `
  number
  title
  url
  body
  state
  headRefName
  baseRefName
  isCrossRepository
  headRefOid
  mergeable
  mergeStateStatus
  viewerCanUpdateBranch
  commits(last: 1) {
    nodes { commit { statusCheckRollup { state } } }
  }
  comments(last: 100) {
    nodes { body }
  }
  reviews(last: 100) {
    nodes { body }
  }
  reviewThreads(first: 100) {
    nodes {
      isResolved
      comments(first: 100) { nodes { body } }
    }
  }
  latestOpinionatedReviews(first: 100) {
    nodes { state submittedAt author { login } }
  }
`;

export const PULL_REQUESTS_QUERY = `
query($owner: String!, $name: String!, $cursor: String) {
  repository(owner: $owner, name: $name) {
    pullRequests(states: OPEN, first: ${PULL_REQUESTS_PER_PAGE}, after: $cursor) {
      pageInfo { hasNextPage endCursor }
      nodes { ${PULL_REQUEST_FIELDS} }
    }
  }
}`;

export const PULL_REQUEST_QUERY = `
query($owner: String!, $name: String!, $number: Int!) {
  repository(owner: $owner, name: $name) {
    pullRequest(number: $number) { ${PULL_REQUEST_FIELDS} }
  }
}`;

const CLOSING_ISSUES_PER_PAGE = 100;

export const CLOSING_ISSUES_QUERY = `
query($owner: String!, $name: String!, $number: Int!, $cursor: String) {
  repository(owner: $owner, name: $name) {
    pullRequest(number: $number) {
      closingIssuesReferences(first: ${CLOSING_ISSUES_PER_PAGE}, after: $cursor) {
        pageInfo { hasNextPage endCursor }
        nodes { number repository { nameWithOwner } }
      }
    }
  }
}`;

const VIEWER_QUERY = `query { viewer { login } }`;

async function githubGraphql<T>(query: string, variables: Record<string, unknown>): Promise<T> {
  const response = await fetch("https://api.github.com/graphql", {
    method: "POST",
    headers: {
      Authorization: `Bearer ${GITHUB_AGENT_TOKEN.value}`,
      Accept: GRAPHQL_ACCEPT,
      "Content-Type": "application/json",
    },
    body: JSON.stringify({ query, variables }),
  });

  if (!response.ok) {
    throw new Error(`GitHub API error: ${response.status} ${response.statusText}`);
  }

  const result = (await response.json()) as { errors?: Array<{ message: string }>; data?: T };

  if (result.errors && result.errors.length > 0) {
    throw new Error(`GitHub GraphQL error: ${result.errors.map((e) => e.message).join("; ")}`);
  }

  if (result.data === undefined) {
    throw new Error("GitHub GraphQL error: response contained no data");
  }

  return result.data;
}

async function fetchViewerLogin(): Promise<string> {
  if (!viewerLoginPromise) {
    viewerLoginPromise = githubGraphql<{ viewer: { login: string } }>(VIEWER_QUERY, {}).then(
      (data) => data.viewer.login,
    );
    viewerLoginPromise.catch(() => {
      viewerLoginPromise = null;
    });
  }
  return viewerLoginPromise;
}

export function mapGitHubCiState(rollupState: string | null): ReviewRequestCiState {
  if (rollupState === null) return "none";
  switch (rollupState) {
    case "SUCCESS":
      return "success";
    case "FAILURE":
    case "ERROR":
      return "failed";
    case "EXPECTED":
    case "PENDING":
      return "running";
    default:
      throw new Error(`Unknown GitHub status check rollup state: ${rollupState}`);
  }
}

export function mapGitHubState(state: GitHubPullRequestNode["state"]): ReviewRequestState {
  switch (state) {
    case "OPEN":
      return "open";
    case "MERGED":
      return "merged";
    case "CLOSED":
      return "closed";
    default:
      throw new Error(`Unknown GitHub pull request state: ${String(state)}`);
  }
}

function latestHumanApprovalAt(node: GitHubApprovalNode, viewerLogin: string): string | null {
  const approvedAt = node.latestOpinionatedReviews.nodes
    .filter((review) => review.state === "APPROVED" && review.author !== null && review.author.login !== viewerLogin)
    .map((review) => {
      if (review.submittedAt === null) {
        throw new Error(`#${node.number} has an APPROVED review by ${review.author!.login} without a submittedAt`);
      }
      return review.submittedAt;
    });
  return latestTimestamp(approvedAt);
}

export function mapPullRequestNode(node: GitHubPullRequestNode, viewerLogin: string): RepoReviewRequest {
  const rollupState = node.commits.nodes[0]?.commit.statusCheckRollup?.state ?? null;
  return {
    id: String(node.number),
    reference: `#${node.number}`,
    title: node.title,
    url: node.url,
    body: node.body || null,
    kind: "pull_request",
    state: mapGitHubState(node.state),
    sourceBranch: node.headRefName,
    targetBranch: node.baseRefName,
    fromFork: node.isCrossRepository,
    headSha: node.headRefOid,
    ciState: mapGitHubCiState(rollupState),
    hasConflicts: node.mergeable === "CONFLICTING",
    needsRebase: node.mergeStateStatus === "BEHIND" || node.viewerCanUpdateBranch,
    mergeStateKnown: node.mergeable !== "UNKNOWN" && node.mergeStateStatus !== "UNKNOWN",
    rebaseInProgress: false,
    rebaseError: null,
    humanApprovedAt: latestHumanApprovalAt(node, viewerLogin),
    hasUnresolvedComments: node.reviewThreads.nodes.some((thread) => !thread.isResolved),
    hasPlaceholderComment: [
      ...node.comments.nodes,
      ...node.reviews.nodes,
      ...node.reviewThreads.nodes.flatMap((thread) => thread.comments.nodes),
    ].some((comment) => isStdinPlaceholderBody(comment.body)),
  };
}

interface PullRequestsPage {
  repository: {
    pullRequests: {
      pageInfo: { hasNextPage: boolean; endCursor: string | null };
      nodes: GitHubPullRequestNode[];
    };
  } | null;
}

export async function fetchOpenPullRequests(repoFullName: string): Promise<RepoReviewRequest[]> {
  const [owner, name] = repoFullName.split("/");
  const viewerLogin = await fetchViewerLogin();
  const items: RepoReviewRequest[] = [];
  let cursor: string | null = null;

  for (let page = 1; page <= MAX_PAGES; page++) {
    const data: PullRequestsPage = await githubGraphql<PullRequestsPage>(PULL_REQUESTS_QUERY, {
      owner,
      name,
      cursor,
    });

    if (!data.repository) {
      throw new Error(`GitHub repository not found: ${repoFullName}`);
    }

    const { pageInfo, nodes } = data.repository.pullRequests;

    for (const pullRequest of nodes) {
      items.push(mapPullRequestNode(pullRequest, viewerLogin));
    }

    if (!pageInfo.hasNextPage) break;
    cursor = pageInfo.endCursor;
  }

  return items;
}

interface PullRequestApprovalsPage {
  repository: {
    pullRequests: {
      pageInfo: { hasNextPage: boolean; endCursor: string | null };
      nodes: GitHubApprovalNode[];
    };
  } | null;
}

export async function fetchPullRequestApprovals(repoFullName: string, ids: string[]): Promise<ReviewRequestApproval[]> {
  const [owner, name] = repoFullName.split("/");
  const viewerLogin = await fetchViewerLogin();
  const wanted = new Set(ids);
  const approvals: ReviewRequestApproval[] = [];
  let cursor: string | null = null;

  for (let page = 1; page <= MAX_PAGES; page++) {
    const data: PullRequestApprovalsPage = await githubGraphql<PullRequestApprovalsPage>(
      PULL_REQUEST_APPROVALS_QUERY,
      { owner, name, cursor },
    );

    if (!data.repository) {
      throw new Error(`GitHub repository not found: ${repoFullName}`);
    }

    const { pageInfo, nodes } = data.repository.pullRequests;

    for (const node of nodes) {
      if (!wanted.has(String(node.number))) continue;
      approvals.push({
        id: String(node.number),
        reference: `#${node.number}`,
        headSha: node.headRefOid,
        fromFork: node.isCrossRepository,
        humanApprovedAt: latestHumanApprovalAt(node, viewerLogin),
      });
    }

    if (!pageInfo.hasNextPage) break;
    cursor = pageInfo.endCursor;
  }

  return approvals;
}

export async function fetchPullRequest(repoFullName: string, id: string): Promise<RepoReviewRequest> {
  const [owner, name] = repoFullName.split("/");
  const viewerLogin = await fetchViewerLogin();

  const data = await githubGraphql<{
    repository: { pullRequest: GitHubPullRequestNode | null } | null;
  }>(PULL_REQUEST_QUERY, { owner, name, number: parseInt(id, 10) });

  if (!data.repository?.pullRequest) {
    throw new Error(`GitHub pull request not found: ${repoFullName}#${id}`);
  }

  return mapPullRequestNode(data.repository.pullRequest, viewerLogin);
}

interface ClosingIssuesPage {
  repository: {
    pullRequest: {
      closingIssuesReferences: {
        pageInfo: { hasNextPage: boolean; endCursor: string | null };
        nodes: Array<{ number: number; repository: { nameWithOwner: string } }>;
      };
    } | null;
  } | null;
}

export async function fetchPullRequestClosingReferences(repoFullName: string, id: string): Promise<string[]> {
  const [owner, name] = repoFullName.split("/");
  const references: string[] = [];
  let cursor: string | null = null;

  for (let page = 1; page <= MAX_PAGES; page++) {
    const data: ClosingIssuesPage = await githubGraphql<ClosingIssuesPage>(CLOSING_ISSUES_QUERY, {
      owner,
      name,
      number: parseInt(id, 10),
      cursor,
    });

    const pullRequest = data.repository?.pullRequest;
    if (!pullRequest) {
      throw new Error(`GitHub pull request not found: ${repoFullName}#${id}`);
    }

    const { nodes, pageInfo } = pullRequest.closingIssuesReferences;
    for (const node of nodes) {
      if (node.repository.nameWithOwner.toLowerCase() === repoFullName.toLowerCase()) {
        references.push(`#${node.number}`);
      }
    }

    if (!pageInfo.hasNextPage) return references;
    cursor = pageInfo.endCursor;
  }

  throw new Error(`${repoFullName}#${id} closes more than ${MAX_PAGES * CLOSING_ISSUES_PER_PAGE} issues`);
}

export async function fetchPullRequestDiffHash(
  repoFullName: string,
  id: string,
): Promise<string | null> {
  const response = await fetch(`https://api.github.com/repos/${repoFullName}/pulls/${id}`, {
    headers: {
      Authorization: `Bearer ${GITHUB_AGENT_TOKEN.value}`,
      Accept: "application/vnd.github.v3.diff",
    },
  });

  if (response.status === DIFF_TOO_LARGE_STATUS) {
    console.warn(
      `GitHub refused to render the diff of ${repoFullName}#${id} (${response.status} ${response.statusText}); treating it as changed`,
    );
    return null;
  }

  if (!response.ok) {
    const detail = await response.text();
    throw new Error(`GitHub API error: ${response.status} ${response.statusText}: ${detail}`);
  }

  return hashDiffText(await response.text());
}

async function githubRest(token: ForgeToken, method: string, path: string, body?: unknown): Promise<Response> {
  const response = await fetch(`https://api.github.com${path}`, {
    method,
    headers: {
      Authorization: `Bearer ${token.value}`,
      Accept: "application/vnd.github.v3+json",
      ...(body !== undefined ? { "Content-Type": "application/json" } : {}),
    },
    body: body !== undefined ? JSON.stringify(body) : undefined,
  });

  if (!response.ok) {
    const detail = await response.text();
    throw new Error(
      `GitHub API error (using ${token.envName}): ${response.status} ${response.statusText}: ${detail}`,
    );
  }

  return response;
}

export async function rebasePullRequest(repoFullName: string, id: string): Promise<void> {
  await githubRest(GITHUB_AGENT_TOKEN, "PUT", `/repos/${repoFullName}/pulls/${id}/update-branch`);
}

export async function retargetPullRequest(repoFullName: string, id: string, branch: string): Promise<void> {
  await githubRest(GITHUB_AGENT_TOKEN, "PATCH", `/repos/${repoFullName}/pulls/${id}`, { base: branch });
}

export async function fetchGitHubDefaultBranch(repoFullName: string): Promise<string> {
  const response = await githubRest(GITHUB_AGENT_TOKEN, "GET", `/repos/${repoFullName}`);
  const { default_branch: defaultBranch } = (await response.json()) as { default_branch?: unknown };
  if (typeof defaultBranch !== "string" || defaultBranch === "") {
    throw new Error(`GitHub repository ${repoFullName} reported no default branch`);
  }
  return defaultBranch;
}

export async function fetchGitHubBranchSha(repoFullName: string, branch: string): Promise<string> {
  const response = await githubRest(
    GITHUB_AGENT_TOKEN,
    "GET",
    `/repos/${repoFullName}/branches/${encodeURIComponent(branch)}`,
  );
  const { commit } = (await response.json()) as { commit?: { sha?: unknown } };
  if (typeof commit?.sha !== "string" || commit.sha === "") {
    throw new Error(`GitHub branch ${repoFullName}@${branch} reported no commit sha`);
  }
  return commit.sha;
}

async function fetchGitHubTreeSha(repoFullName: string, sha: string): Promise<string> {
  const response = await githubRest(GITHUB_AGENT_TOKEN, "GET", `/repos/${repoFullName}/git/commits/${sha}`);
  const { tree } = (await response.json()) as { tree?: { sha?: unknown } };
  if (typeof tree?.sha !== "string" || tree.sha === "") {
    throw new Error(`GitHub commit ${repoFullName}@${sha} reported no tree sha`);
  }
  return tree.sha;
}

export async function haveSameGitHubTree(repoFullName: string, shaA: string, shaB: string): Promise<boolean> {
  const [treeA, treeB] = await Promise.all([
    fetchGitHubTreeSha(repoFullName, shaA),
    fetchGitHubTreeSha(repoFullName, shaB),
  ]);
  return treeA === treeB;
}

async function fetchPullRequestHead(
  repoFullName: string,
  id: string,
): Promise<{ title: string; branch: string; headSha: string }> {
  const response = await githubRest(GITHUB_AGENT_TOKEN, "GET", `/repos/${repoFullName}/pulls/${id}`);
  const { title, head } = (await response.json()) as { title?: unknown; head?: { ref?: unknown; sha?: unknown } };
  if (typeof title !== "string" || typeof head?.ref !== "string" || typeof head.sha !== "string") {
    throw new Error(`GitHub pull request ${repoFullName}#${id} reported no title, head branch or head sha`);
  }
  return { title, branch: head.ref, headSha: head.sha };
}

async function requirePullRequestHead(
  repoFullName: string,
  id: string,
  { headSha, ontoSha }: RestackTarget,
): Promise<{ title: string; branch: string }> {
  const pullRequest = await fetchPullRequestHead(repoFullName, id);
  if (pullRequest.headSha !== headSha) {
    throw new Error(
      `${repoFullName}#${id} moved from ${headSha} to ${pullRequest.headSha} while it was being restacked onto ${ontoSha}`,
    );
  }
  return pullRequest;
}

export async function restackPullRequestOnto(repoFullName: string, id: string, target: RestackTarget): Promise<string> {
  const { title } = await requirePullRequestHead(repoFullName, id, target);
  const tree = await fetchGitHubTreeSha(repoFullName, target.headSha);
  const created = await githubRest(GITHUB_AGENT_TOKEN, "POST", `/repos/${repoFullName}/git/commits`, {
    message: title,
    tree,
    parents: [target.ontoSha],
  });
  const { sha } = (await created.json()) as { sha?: unknown };
  if (typeof sha !== "string" || sha === "") {
    throw new Error(`GitHub created the restacked commit of ${repoFullName}#${id} without reporting its sha`);
  }
  const { branch } = await requirePullRequestHead(repoFullName, id, target);
  const ref = branch.split("/").map(encodeURIComponent).join("/");
  await githubRest(GITHUB_AGENT_TOKEN, "PATCH", `/repos/${repoFullName}/git/refs/heads/${ref}`, { sha, force: true });
  return sha;
}

export async function approvePullRequest(repoFullName: string, id: string, headSha: string): Promise<void> {
  await githubRest(GITHUB_MERGE_TOKEN, "POST", `/repos/${repoFullName}/pulls/${id}/reviews`, {
    commit_id: headSha,
    event: "APPROVE",
  });
}

async function fetchMergeLogin(): Promise<string> {
  if (!mergeLoginPromise) {
    mergeLoginPromise = githubRest(GITHUB_MERGE_TOKEN, "GET", "/user")
      .then((response) => response.json() as Promise<{ login: string }>)
      .then((user) => user.login);
    mergeLoginPromise.catch(() => {
      mergeLoginPromise = null;
    });
  }
  return mergeLoginPromise;
}

interface GitHubReview {
  id: number;
  state: string;
  user: { login: string } | null;
}

async function fetchReviews(repoFullName: string, id: string): Promise<GitHubReview[]> {
  const reviews: GitHubReview[] = [];
  for (let page = 1; page <= MAX_PAGES; page++) {
    const response = await githubRest(
      GITHUB_AGENT_TOKEN,
      "GET",
      `/repos/${repoFullName}/pulls/${id}/reviews?per_page=100&page=${page}`,
    );
    const batch = (await response.json()) as GitHubReview[];
    reviews.push(...batch);
    if (batch.length < 100) return reviews;
  }
  throw new Error(`${repoFullName}#${id} has more than ${MAX_PAGES * 100} reviews`);
}

export async function unapprovePullRequest(repoFullName: string, id: string): Promise<void> {
  const [mergeLogin, reviews] = await Promise.all([fetchMergeLogin(), fetchReviews(repoFullName, id)]);
  for (const review of reviews) {
    if (review.state !== "APPROVED" || review.user?.login !== mergeLogin) continue;
    await githubRest(GITHUB_MERGE_TOKEN, "PUT", `/repos/${repoFullName}/pulls/${id}/reviews/${review.id}/dismissals`, {
      message: "Approval revoked in Code Remote Control",
      event: "DISMISS",
    });
  }
}

export async function mergePullRequest(repoFullName: string, id: string): Promise<string> {
  const config = await loadConfigurations();
  const response = await githubRest(GITHUB_MERGE_TOKEN, "PUT", `/repos/${repoFullName}/pulls/${id}/merge`, {
    merge_method: config.merge_method ?? "merge",
  });
  const { sha } = (await response.json()) as { sha?: unknown };
  if (typeof sha !== "string" || sha === "") {
    throw new Error(`GitHub merged ${repoFullName}#${id} without reporting the resulting commit sha`);
  }
  return sha;
}
