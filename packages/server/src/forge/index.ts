import type { RepoReviewRequest, RepoSource, RepoWorkItem } from "../types.js";
import {
  approvePullRequest,
  fetchGitHubBranchSha,
  fetchGitHubDefaultBranch,
  fetchOpenIssues,
  fetchOpenPullRequests,
  fetchPullRequest,
  fetchPullRequestApprovals,
  fetchPullRequestClosingReferences,
  fetchPullRequestDiffHash,
  mergePullRequest,
  rebasePullRequest,
  retargetPullRequest,
  unapprovePullRequest,
} from "./github.js";
import {
  approveMergeRequest,
  fetchGitLabBranchSha,
  fetchGitLabDefaultBranch,
  fetchMergeRequest,
  fetchMergeRequestApprovals,
  fetchMergeRequestClosingReferences,
  fetchMergeRequestDiffHash,
  fetchOpenIssuesAndWorkItems,
  fetchOpenMergeRequests,
  mergeMergeRequest,
  rebaseMergeRequest,
  retargetMergeRequest,
  unapproveMergeRequest,
} from "./gitlab.js";

export interface ReviewRequestApproval {
  id: string;
  reference: string;
  headSha: string;
  fromFork: boolean;
  humanApprovedAt: string | null;
}

export interface Forge {
  listWorkItems(repoFullName: string): Promise<RepoWorkItem[]>;
  listReviewRequests(repoFullName: string): Promise<RepoReviewRequest[]>;
  listApprovals(repoFullName: string, ids: string[]): Promise<ReviewRequestApproval[]>;
  getReviewRequest(repoFullName: string, id: string): Promise<RepoReviewRequest>;
  getClosingWorkItemReferences(repoFullName: string, id: string): Promise<string[]>;
  getDiffHash(repoFullName: string, id: string): Promise<string | null>;
  rebase(repoFullName: string, id: string): Promise<void>;
  approve(repoFullName: string, id: string, headSha: string): Promise<void>;
  unapprove(repoFullName: string, id: string): Promise<void>;
  merge(repoFullName: string, id: string): Promise<string>;
  retarget(repoFullName: string, id: string, branch: string): Promise<void>;
  getDefaultBranch(repoFullName: string): Promise<string>;
  getBranchSha(repoFullName: string, branch: string): Promise<string>;
}

const githubForge: Forge = {
  listWorkItems: fetchOpenIssues,
  listReviewRequests: fetchOpenPullRequests,
  listApprovals: fetchPullRequestApprovals,
  getReviewRequest: fetchPullRequest,
  getClosingWorkItemReferences: fetchPullRequestClosingReferences,
  getDiffHash: fetchPullRequestDiffHash,
  rebase: rebasePullRequest,
  approve: approvePullRequest,
  unapprove: unapprovePullRequest,
  merge: mergePullRequest,
  retarget: retargetPullRequest,
  getDefaultBranch: fetchGitHubDefaultBranch,
  getBranchSha: fetchGitHubBranchSha,
};

const gitlabForge: Forge = {
  listWorkItems: fetchOpenIssuesAndWorkItems,
  listReviewRequests: fetchOpenMergeRequests,
  listApprovals: fetchMergeRequestApprovals,
  getReviewRequest: fetchMergeRequest,
  getClosingWorkItemReferences: fetchMergeRequestClosingReferences,
  getDiffHash: fetchMergeRequestDiffHash,
  rebase: rebaseMergeRequest,
  approve: approveMergeRequest,
  unapprove: unapproveMergeRequest,
  merge: mergeMergeRequest,
  retarget: retargetMergeRequest,
  getDefaultBranch: fetchGitLabDefaultBranch,
  getBranchSha: fetchGitLabBranchSha,
};

export function getForge(source: RepoSource): Forge {
  return source === "gitlab" ? gitlabForge : githubForge;
}
