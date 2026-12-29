import type { Task, TaskAttempt, TaskPhase } from "./protocol.ts";

export function makeTask(id: string, phase: TaskPhase, createdAt: string): Task {
  return {
    id,
    repoFullName: "example/repo",
    repoSource: "github",
    workItem: {
      id,
      reference: `#${id}`,
      title: `Task ${id}`,
      url: `https://example.test/issues/${id}`,
      body: null,
      kind: "issue",
    },
    sourceText: null,
    quickPromptId: null,
    watchedRepoId: null,
    createdIssueUrl: null,
    configByStep: {
      create_issue: "default",
      implement: "default",
      fix_ci: "default",
      rebase: "default",
      review: "default",
      address_comments: "default",
    },
    phase,
    reviewRequest: null,
    lastReviewedSha: null,
    lastReviewedDiffHash: null,
    approval: null,
    approvalCancelledAt: null,
    releaseCandidate: null,
    restack: null,
    forgeRebase: null,
    activeContainerId: null,
    activeStep: null,
    attemptsByStep: { create_issue: 0, implement: 1, fix_ci: 0, rebase: 0, review: 0, address_comments: 0 },
    attempts: [],
    completedStages: [],
    stageStartedAt: createdAt,
    mergedAt: null,
    consecutiveErrors: 0,
    error: null,
    createdAt,
    updatedAt: createdAt,
  };
}

export function makeAttempt(overrides: Partial<TaskAttempt>): TaskAttempt {
  return {
    step: "implement",
    containerId: null,
    headShaBefore: null,
    diffHashBefore: null,
    startedAt: "2026-01-01T00:00:00.000Z",
    finishedAt: "2026-01-01T00:10:00.000Z",
    finishedObservation: null,
    error: null,
    pokeCount: 0,
    lastPokedAt: null,
    resumedAt: null,
    isMaterial: null,
    closureNotice: null,
    ...overrides,
  };
}
