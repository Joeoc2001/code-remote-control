import type { InstanceStatus, ManagedContainer } from "./protocol.ts";

export function makeContainer(id: string, createdAt: string, status = "running"): ManagedContainer {
  return {
    id,
    name: `crc-${id}`,
    configName: "default",
    agent: "claude",
    repoName: "example/repo",
    status,
    health: { container: status === "running" ? "running" : "stopped", agent: "unknown", gpu: "none" },
    createdAt,
  };
}

export function makeCodeStatus(currentTaskDescription: string | null = null) {
  return {
    branch: "main",
    commitSha: "0000000",
    headSha: "0000000",
    orgName: null,
    repoName: null,
    provider: "github",
    currentTaskDescription,
    createdIssueUrl: null,
    isMaterialChange: null,
    reviewRequest: null,
    pipeline: null,
    warnings: [],
    updatedAt: "2026-01-01T00:00:00.000Z",
  };
}

export function makeStatuses(state: InstanceStatus["state"], currentTaskDescription?: string) {
  return {
    instanceStatus: { state, updatedAt: null, lastActivityAt: null },
    codeStatus: makeCodeStatus(currentTaskDescription),
  };
}
