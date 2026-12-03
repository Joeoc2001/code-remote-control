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
  haveSameGitHubTree,
  mergePullRequest,
  rebasePullRequest,
  restackPullRequestOnto,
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
  haveSameGitLabTree,
  mergeMergeRequest,
  rebaseMergeRequest,
  restackMergeRequestOnto,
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

export interface RestackTarget {
  headSha: string;
  ontoSha: string;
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
  haveSameTree(repoFullName: string, shaA: string, shaB: string): Promise<boolean>;
  restackOnto(repoFullName: string, id: string, target: RestackTarget): Promise<string>;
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
  haveSameTree: haveSameGitHubTree,
  restackOnto: restackPullRequestOnto,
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
  haveSameTree: haveSameGitLabTree,
  restackOnto: restackMergeRequestOnto,
};

export function getForge(source: RepoSource): Forge {
  return source === "gitlab" ? gitlabForge : githubForge;
}
