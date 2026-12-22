import type {
  GitLabRepo,
  RepoReviewRequest,
  RepoWorkItem,
  ReviewRequestCiState,
  ReviewRequestState,
} from "../types.js";
import { GITLAB_AGENT_TOKEN, GITLAB_MERGE_TOKEN, loadConfigurations, type ForgeToken } from "../config.js";
import { hashDiffText } from "./diff-hash.js";
import { isStdinPlaceholderBody } from "./body.js";
import { latestTimestamp } from "./timestamp.js";
import type { RestackTarget, ReviewRequestApproval } from "./index.js";

const MAX_PAGES = 10;
const CACHE_TTL_MS = 5 * 60 * 1000;

let repoCache: { repos: GitLabRepo[]; fetchedAt: number } | null = null;
let currentUsernamePromise: Promise<string> | null = null;
let mergeUsernamePromise: Promise<string> | null = null;

export function isGitLabConfigured(): boolean {
  return GITLAB_AGENT_TOKEN.value.length > 0;
}

async function gitlabApiBase(): Promise<string> {
  const config = await loadConfigurations();
  const gitlabUrl = config.gitlab_url || "https://gitlab.com";
  return gitlabUrl.replace(/\/+$/, "");
}

async function gitlabRequest(
  method: string,
  url: string,
  body?: unknown,
  token: ForgeToken = GITLAB_AGENT_TOKEN,
): Promise<Response> {
  const response = await fetch(url, {
    method,
    headers: {
      "PRIVATE-TOKEN": token.value,
      ...(body !== undefined ? { "Content-Type": "application/json" } : {}),
    },
    body: body !== undefined ? JSON.stringify(body) : undefined,
  });

  if (!response.ok) {
    const detail = await response.text();
    throw new Error(
      `GitLab API error (using ${token.envName}): ${response.status} ${response.statusText}: ${detail}`,
    );
  }

  return response;
}

async function fetchUsername(token: ForgeToken): Promise<string> {
  const apiBase = await gitlabApiBase();
  const response = await gitlabRequest("GET", `${apiBase}/api/v4/user`, undefined, token);
  const user = (await response.json()) as { username: string };
  return user.username;
}

async function fetchCurrentUsername(): Promise<string> {
  if (!currentUsernamePromise) {
    currentUsernamePromise = fetchUsername(GITLAB_AGENT_TOKEN);
    currentUsernamePromise.catch(() => {
      currentUsernamePromise = null;
    });
  }
  return currentUsernamePromise;
}

async function fetchMergeUsername(): Promise<string> {
  if (!mergeUsernamePromise) {
    mergeUsernamePromise = fetchUsername(GITLAB_MERGE_TOKEN);
    mergeUsernamePromise.catch(() => {
      mergeUsernamePromise = null;
    });
  }
  return mergeUsernamePromise;
}

export async function fetchRepos(): Promise<GitLabRepo[]> {
  if (!isGitLabConfigured()) return [];

  if (repoCache && Date.now() - repoCache.fetchedAt < CACHE_TTL_MS) {
    return repoCache.repos;
  }

  const apiBase = await gitlabApiBase();
  const repos: GitLabRepo[] = [];
  let page = 1;
  const perPage = 100;

  while (page <= MAX_PAGES) {
    const response = await gitlabRequest(
      "GET",
      `${apiBase}/api/v4/projects?membership=true&per_page=${perPage}&page=${page}&order_by=updated_at`,
    );

    const data = (await response.json()) as Array<{
      path_with_namespace: string;
      description: string | null;
      visibility: string;
      default_branch: string;
    }>;

    if (data.length === 0) break;

    for (const project of data) {
      repos.push({
        fullName: project.path_with_namespace,
        description: project.description,
        private: project.visibility !== "public",
        defaultBranch: project.default_branch,
      });
    }

    if (data.length < perPage) break;
    page++;
  }

  repoCache = { repos, fetchedAt: Date.now() };
  return repos;
}

async function fetchGitLabItems(
  repoFullName: string,
  endpoint: "issues" | "work_items",
): Promise<RepoWorkItem[]> {
  const apiBase = await gitlabApiBase();
  const encodedProject = encodeURIComponent(repoFullName);
  const items: RepoWorkItem[] = [];
  let page = 1;
  const perPage = 100;

  while (page <= MAX_PAGES) {
    const response = await gitlabRequest(
      "GET",
      `${apiBase}/api/v4/projects/${encodedProject}/${endpoint}?state=opened&per_page=${perPage}&page=${page}`,
    );

    const data = (await response.json()) as Array<{
      id: number;
      iid?: number;
      title: string;
      web_url: string;
      description: string | null;
    }>;

    if (data.length === 0) break;

    for (const item of data) {
      const reference = typeof item.iid === "number" ? `#${item.iid}` : String(item.id);
      items.push({
        id: `${endpoint}:${item.id}`,
        reference,
        title: item.title,
        url: item.web_url,
        body: item.description,
        kind: endpoint === "issues" ? "issue" : "work_item",
      });
    }

    if (data.length < perPage) break;
    page++;
  }

  return items;
}

export async function fetchOpenIssuesAndWorkItems(repoFullName: string): Promise<RepoWorkItem[]> {
  if (!isGitLabConfigured()) return [];
  const issues = await fetchGitLabItems(repoFullName, "issues");
  let workItems: RepoWorkItem[] = [];

  try {
    workItems = await fetchGitLabItems(repoFullName, "work_items");
  } catch (err) {
    console.warn("GitLab work items unavailable:", err);
  }

  const seenUrls = new Set<string>();
  return [...issues, ...workItems].filter((item) => {
    if (seenUrls.has(item.url)) return false;
    seenUrls.add(item.url);
    return true;
  });
}

async function mapWithConcurrency<T, R>(
  items: T[],
  limit: number,
  fn: (item: T) => Promise<R>,
): Promise<R[]> {
  const results = new Array<R>(items.length);
  let next = 0;
  const workers = Array.from({ length: Math.min(limit, items.length) }, async () => {
    while (next < items.length) {
      const index = next++;
      results[index] = await fn(items[index]);
    }
  });
  await Promise.all(workers);
  return results;
}

export interface GitLabDiscussionNote {
  resolvable: boolean;
  resolved: boolean;
  system: boolean;
  body: string;
}

export interface DiscussionSummary {
  hasUnresolvedComments: boolean;
  hasPlaceholderComment: boolean;
}

export function summariseDiscussions(
  discussions: Array<{ notes: GitLabDiscussionNote[] }>,
  seed: DiscussionSummary = { hasUnresolvedComments: false, hasPlaceholderComment: false },
): DiscussionSummary {
  const notes = discussions.flatMap((discussion) => discussion.notes);
  return {
    hasUnresolvedComments:
      seed.hasUnresolvedComments || notes.some((note) => note.resolvable && !note.resolved),
    hasPlaceholderComment:
      seed.hasPlaceholderComment ||
      notes.some((note) => !note.system && isStdinPlaceholderBody(note.body)),
  };
}

async function fetchDiscussionSummary(
  apiBase: string,
  encodedProject: string,
  mergeRequestIid: number,
): Promise<DiscussionSummary> {
  let summary: DiscussionSummary = { hasUnresolvedComments: false, hasPlaceholderComment: false };
  let page = 1;
  const perPage = 100;

  while (page <= MAX_PAGES) {
    const response = await gitlabRequest(
      "GET",
      `${apiBase}/api/v4/projects/${encodedProject}/merge_requests/${mergeRequestIid}/discussions?per_page=${perPage}&page=${page}`,
    );

    const data = (await response.json()) as Array<{ notes: GitLabDiscussionNote[] }>;

    summary = summariseDiscussions(data, summary);
    if (summary.hasUnresolvedComments && summary.hasPlaceholderComment) return summary;

    if (data.length < perPage) break;
    page++;
  }

  return summary;
}

interface GitLabApproval {
  username: string;
  approvedAt: string;
}

async function fetchApprovals(
  apiBase: string,
  encodedProject: string,
  mergeRequestIid: number | string,
): Promise<GitLabApproval[]> {
  const response = await gitlabRequest(
    "GET",
    `${apiBase}/api/v4/projects/${encodedProject}/merge_requests/${mergeRequestIid}/approvals`,
  );
  const approvals = (await response.json()) as {
    approved_by: Array<{ user: { username: string }; approved_at?: string }>;
  };
  return approvals.approved_by.map((entry) => {
    if (typeof entry.approved_at !== "string") {
      throw new Error(`GitLab did not report when ${entry.user.username} approved !${mergeRequestIid}`);
    }
    return { username: entry.user.username, approvedAt: entry.approved_at };
  });
}

async function fetchHumanApprovedAt(
  apiBase: string,
  encodedProject: string,
  mergeRequestIid: number,
): Promise<string | null> {
  const [approvals, currentUsername] = await Promise.all([
    fetchApprovals(apiBase, encodedProject, mergeRequestIid),
    fetchCurrentUsername(),
  ]);
  return latestTimestamp(
    approvals.filter((approval) => approval.username !== currentUsername).map((approval) => approval.approvedAt),
  );
}

export interface GitLabMergeRequestDetail {
  iid: number;
  title: string;
  web_url: string;
  description: string | null;
  state: string;
  source_branch: string;
  target_branch: string;
  source_project_id: number;
  target_project_id: number;
  sha: string;
  has_conflicts: boolean;
  diverged_commits_count?: number;
  rebase_in_progress?: boolean;
  merge_error?: string | null;
  detailed_merge_status?: string;
  merge_status?: string;
  head_pipeline: { status: string } | null;
}

export function mapGitLabCiState(pipelineStatus: string | null): ReviewRequestCiState {
  if (pipelineStatus === null) return "none";
  switch (pipelineStatus) {
    case "created":
    case "waiting_for_resource":
    case "waiting_for_callback":
    case "preparing":
    case "pending":
    case "scheduled":
      return "pending";
    case "running":
      return "running";
    case "success":
      return "success";
    case "failed":
    case "canceled":
    case "canceling":
      return "failed";
    case "skipped":
    case "manual":
      return "none";
    default:
      throw new Error(`Unknown GitLab pipeline status: ${pipelineStatus}`);
  }
}

export function mapGitLabState(state: string): ReviewRequestState {
  switch (state) {
    case "opened":
    case "locked":
      return "open";
    case "merged":
      return "merged";
    case "closed":
      return "closed";
    default:
      throw new Error(`Unknown GitLab merge request state: ${state}`);
  }
}

const UNSETTLED_MERGE_STATUSES = new Set(["checking", "unchecked", "preparing", "approvals_syncing"]);

export function mapMergeRequestDetail(
  detail: GitLabMergeRequestDetail,
  discussions: DiscussionSummary,
  humanApprovedAt: string | null,
): RepoReviewRequest {
  const mergeStatus = detail.detailed_merge_status ?? detail.merge_status ?? "unchecked";
  return {
    id: String(detail.iid),
    reference: `!${detail.iid}`,
    title: detail.title,
    url: detail.web_url,
    body: detail.description,
    kind: "merge_request",
    state: mapGitLabState(detail.state),
    sourceBranch: detail.source_branch,
    targetBranch: detail.target_branch,
    fromFork: detail.source_project_id !== detail.target_project_id,
    headSha: detail.sha,
    ciState: mapGitLabCiState(detail.head_pipeline?.status ?? null),
    hasConflicts: detail.has_conflicts,
    needsRebase: (detail.diverged_commits_count ?? 0) > 0,
    mergeStateKnown: !UNSETTLED_MERGE_STATUSES.has(mergeStatus),
    rebaseInProgress: detail.rebase_in_progress ?? false,
    rebaseError: detail.merge_error?.trim() || null,
    humanApprovedAt,
    hasUnresolvedComments: discussions.hasUnresolvedComments,
    hasPlaceholderComment: discussions.hasPlaceholderComment,
  };
}

async function buildMergeRequest(
  apiBase: string,
  encodedProject: string,
  mergeRequestIid: number,
): Promise<RepoReviewRequest> {
  const [detailResponse, discussions, humanApprovedAt] = await Promise.all([
    gitlabRequest(
      "GET",
      `${apiBase}/api/v4/projects/${encodedProject}/merge_requests/${mergeRequestIid}?include_diverged_commits_count=true&include_rebase_in_progress=true`,
    ),
    fetchDiscussionSummary(apiBase, encodedProject, mergeRequestIid),
    fetchHumanApprovedAt(apiBase, encodedProject, mergeRequestIid),
  ]);

  const detail = (await detailResponse.json()) as GitLabMergeRequestDetail;
  return mapMergeRequestDetail(detail, discussions, humanApprovedAt);
}

export async function fetchOpenMergeRequests(repoFullName: string): Promise<RepoReviewRequest[]> {
  if (!isGitLabConfigured()) return [];

  const apiBase = await gitlabApiBase();
  const encodedProject = encodeURIComponent(repoFullName);
  const items: RepoReviewRequest[] = [];
  let page = 1;
  const perPage = 100;

  while (page <= MAX_PAGES) {
    const response = await gitlabRequest(
      "GET",
      `${apiBase}/api/v4/projects/${encodedProject}/merge_requests?state=opened&with_merge_status_recheck=true&per_page=${perPage}&page=${page}`,
    );

    const data = (await response.json()) as Array<{ iid: number }>;

    if (data.length === 0) break;

    const built = await mapWithConcurrency(data, 10, (mergeRequest) =>
      buildMergeRequest(apiBase, encodedProject, mergeRequest.iid),
    );
    items.push(...built);

    if (data.length < perPage) break;
    page++;
  }

  return items;
}

interface GitLabMergeRequestListEntry {
  iid: number;
  sha: string;
  source_project_id: number;
  target_project_id: number;
}

export async function fetchMergeRequestApprovals(repoFullName: string, ids: string[]): Promise<ReviewRequestApproval[]> {
  if (!isGitLabConfigured()) return [];

  const apiBase = await gitlabApiBase();
  const encodedProject = encodeURIComponent(repoFullName);
  const wanted = new Set(ids);
  const approvals: ReviewRequestApproval[] = [];
  let page = 1;
  const perPage = 100;

  while (page <= MAX_PAGES) {
    const response = await gitlabRequest(
      "GET",
      `${apiBase}/api/v4/projects/${encodedProject}/merge_requests?state=opened&per_page=${perPage}&page=${page}`,
    );

    const data = (await response.json()) as GitLabMergeRequestListEntry[];

    if (data.length === 0) break;

    const built = await mapWithConcurrency(
      data.filter((mergeRequest) => wanted.has(String(mergeRequest.iid))),
      10,
      async (mergeRequest) => ({
        id: String(mergeRequest.iid),
        reference: `!${mergeRequest.iid}`,
        headSha: mergeRequest.sha,
        fromFork: mergeRequest.source_project_id !== mergeRequest.target_project_id,
        humanApprovedAt: await fetchHumanApprovedAt(apiBase, encodedProject, mergeRequest.iid),
      }),
    );
    approvals.push(...built);

    if (data.length < perPage) break;
    page++;
  }

  return approvals;
}

export async function fetchMergeRequest(repoFullName: string, id: string): Promise<RepoReviewRequest> {
  const apiBase = await gitlabApiBase();
  const encodedProject = encodeURIComponent(repoFullName);
  return buildMergeRequest(apiBase, encodedProject, parseInt(id, 10));
}

export async function fetchMergeRequestClosingReferences(repoFullName: string, id: string): Promise<string[]> {
  const apiBase = await gitlabApiBase();
  const mergeRequestUrl = `${apiBase}/api/v4/projects/${encodeURIComponent(repoFullName)}/merge_requests/${id}`;
  const detailResponse = await gitlabRequest("GET", mergeRequestUrl);
  const { target_project_id: projectId } = (await detailResponse.json()) as GitLabMergeRequestDetail;
  if (typeof projectId !== "number") {
    throw new Error(`GitLab merge request ${repoFullName}!${id} reported no target project id`);
  }

  const references: string[] = [];
  const perPage = 100;

  for (let page = 1; page <= MAX_PAGES; page++) {
    const response = await gitlabRequest("GET", `${mergeRequestUrl}/closes_issues?per_page=${perPage}&page=${page}`);
    const data = (await response.json()) as Array<{ iid?: number; project_id?: number }>;

    for (const issue of data) {
      if (issue.project_id === projectId && typeof issue.iid === "number") {
        references.push(`#${issue.iid}`);
      }
    }

    if (data.length < perPage) return references;
  }

  throw new Error(`GitLab merge request ${repoFullName}!${id} closes more than ${MAX_PAGES * perPage} issues`);
}

export interface GitLabMergeRequestDiff {
  old_path: string;
  new_path: string;
  a_mode: string;
  b_mode: string;
  new_file: boolean;
  renamed_file: boolean;
  deleted_file: boolean;
  diff: string;
}

export function hashMergeRequestDiffs(diffs: GitLabMergeRequestDiff[]): string | null {
  if (diffs.some((file) => file.diff === "")) return null;

  const canonical = diffs
    .map((file) =>
      JSON.stringify([
        file.old_path,
        file.new_path,
        file.a_mode,
        file.b_mode,
        file.new_file,
        file.renamed_file,
        file.deleted_file,
        file.diff,
      ]),
    )
    .sort()
    .join("\n");
  return hashDiffText(canonical);
}

export async function fetchMergeRequestDiffHash(
  repoFullName: string,
  id: string,
): Promise<string | null> {
  const apiBase = await gitlabApiBase();
  const encodedProject = encodeURIComponent(repoFullName);
  const diffs: GitLabMergeRequestDiff[] = [];
  let page = 1;
  const perPage = 100;

  while (page <= MAX_PAGES + 1) {
    const response = await gitlabRequest(
      "GET",
      `${apiBase}/api/v4/projects/${encodedProject}/merge_requests/${id}/diffs?per_page=${perPage}&page=${page}`,
    );

    const data = (await response.json()) as GitLabMergeRequestDiff[];
    if (data.length === 0) break;

    if (page > MAX_PAGES) {
      console.warn(
        `GitLab merge request ${repoFullName}!${id} has more than ${MAX_PAGES * perPage} changed files; treating it as changed`,
      );
      return null;
    }

    diffs.push(...data);
    if (data.length < perPage) break;
    page++;
  }

  const hash = hashMergeRequestDiffs(diffs);
  if (hash === null) {
    console.warn(
      `GitLab merge request ${repoFullName}!${id} reported a file with no diff text; treating it as changed`,
    );
  }
  return hash;
}

export async function rebaseMergeRequest(repoFullName: string, id: string): Promise<void> {
  const apiBase = await gitlabApiBase();
  const encodedProject = encodeURIComponent(repoFullName);
  await gitlabRequest("PUT", `${apiBase}/api/v4/projects/${encodedProject}/merge_requests/${id}/rebase`);
}

export async function retargetMergeRequest(repoFullName: string, id: string, branch: string): Promise<void> {
  const apiBase = await gitlabApiBase();
  const encodedProject = encodeURIComponent(repoFullName);
  await gitlabRequest("PUT", `${apiBase}/api/v4/projects/${encodedProject}/merge_requests/${id}`, {
    target_branch: branch,
  });
}

export async function fetchGitLabDefaultBranch(repoFullName: string): Promise<string> {
  const apiBase = await gitlabApiBase();
  const response = await gitlabRequest("GET", `${apiBase}/api/v4/projects/${encodeURIComponent(repoFullName)}`);
  const { default_branch: defaultBranch } = (await response.json()) as { default_branch?: unknown };
  if (typeof defaultBranch !== "string" || defaultBranch === "") {
    throw new Error(`GitLab project ${repoFullName} reported no default branch`);
  }
  return defaultBranch;
}

export async function fetchGitLabBranchSha(repoFullName: string, branch: string): Promise<string> {
  const apiBase = await gitlabApiBase();
  const response = await gitlabRequest(
    "GET",
    `${apiBase}/api/v4/projects/${encodeURIComponent(repoFullName)}/repository/branches/${encodeURIComponent(branch)}`,
  );
  const { commit } = (await response.json()) as { commit?: { id?: unknown } };
  if (typeof commit?.id !== "string" || commit.id === "") {
    throw new Error(`GitLab branch ${repoFullName}@${branch} reported no commit sha`);
  }
  return commit.id;
}

export async function haveSameGitLabTree(repoFullName: string, shaA: string, shaB: string): Promise<boolean> {
  const apiBase = await gitlabApiBase();
  const query = new URLSearchParams({ from: shaA, to: shaB, straight: "true" });
  const response = await gitlabRequest(
    "GET",
    `${apiBase}/api/v4/projects/${encodeURIComponent(repoFullName)}/repository/compare?${query}`,
  );
  const { diffs, compare_timeout: timedOut } = (await response.json()) as {
    diffs?: unknown;
    compare_timeout?: unknown;
  };
  if (!Array.isArray(diffs) || typeof timedOut !== "boolean") {
    throw new Error(`GitLab comparison of ${repoFullName} ${shaA}..${shaB} reported no diffs or compare_timeout`);
  }
  return diffs.length === 0 && !timedOut;
}

export async function restackMergeRequestOnto(
  repoFullName: string,
  id: string,
  { headSha, ontoSha }: RestackTarget,
): Promise<string> {
  throw new Error(
    `GitLab cannot restack ${repoFullName}!${id} from ${headSha} onto ${ontoSha}: its API cannot create a commit from an existing tree`,
  );
}

export async function approveMergeRequest(repoFullName: string, id: string, headSha: string): Promise<void> {
  const apiBase = await gitlabApiBase();
  const encodedProject = encodeURIComponent(repoFullName);
  await gitlabRequest(
    "POST",
    `${apiBase}/api/v4/projects/${encodedProject}/merge_requests/${id}/approve`,
    { sha: headSha },
    GITLAB_MERGE_TOKEN,
  );
}

export async function unapproveMergeRequest(repoFullName: string, id: string): Promise<void> {
  const apiBase = await gitlabApiBase();
  const encodedProject = encodeURIComponent(repoFullName);
  const [approvals, mergeUsername] = await Promise.all([
    fetchApprovals(apiBase, encodedProject, id),
    fetchMergeUsername(),
  ]);
  if (!approvals.some((approval) => approval.username === mergeUsername)) return;
  await gitlabRequest(
    "POST",
    `${apiBase}/api/v4/projects/${encodedProject}/merge_requests/${id}/unapprove`,
    undefined,
    GITLAB_MERGE_TOKEN,
  );
}

export async function mergeMergeRequest(repoFullName: string, id: string): Promise<string> {
  const config = await loadConfigurations();
  const apiBase = await gitlabApiBase();
  const encodedProject = encodeURIComponent(repoFullName);
  const response = await gitlabRequest(
    "PUT",
    `${apiBase}/api/v4/projects/${encodedProject}/merge_requests/${id}/merge`,
    config.merge_method === "squash" ? { squash: true } : undefined,
    GITLAB_MERGE_TOKEN,
  );
  const merged = (await response.json()) as {
    merge_commit_sha?: string | null;
    squash_commit_sha?: string | null;
    sha?: string | null;
  };
  const sha = merged.merge_commit_sha ?? merged.squash_commit_sha ?? merged.sha;
  if (typeof sha !== "string" || sha === "") {
    throw new Error(`GitLab merged ${repoFullName}!${id} without reporting the resulting commit sha`);
  }
  return sha;
}
