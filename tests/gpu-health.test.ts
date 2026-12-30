import { after, before, describe, test } from "node:test";
import assert from "node:assert/strict";
import type { Page } from "playwright";
import type { ContainerHealth, ManagedContainer } from "./helpers/protocol.ts";
import { startClientApp, type ClientAppHarness } from "./helpers/client-app-harness.ts";
import { makeContainer } from "./helpers/container-fixture.ts";

const CASES: { id: string; health: ContainerHealth; title: string }[] = [
  { id: "no-gpu", health: { container: "running", agent: "healthy", gpu: "none" }, title: "Running · agent ready" },
  { id: "gpu-ready", health: { container: "running", agent: "healthy", gpu: "healthy" }, title: "Running · agent and GPU ready" },
  { id: "gpu-probing", health: { container: "running", agent: "healthy", gpu: "unknown" }, title: "Running · checking the GPU" },
  { id: "gpu-broken", health: { container: "running", agent: "healthy", gpu: "unhealthy" }, title: "Running · GPU unavailable" },
  { id: "both-broken", health: { container: "running", agent: "unhealthy", gpu: "unhealthy" }, title: "Running · agent unhealthy" },
  { id: "gpu-stopped", health: { container: "stopped", agent: "unknown", gpu: "unknown" }, title: "Container offline" },
];

function containerFor(id: string, health: ContainerHealth): ManagedContainer {
  const status = health.container === "running" ? "running" : "exited";
  return { ...makeContainer(id, "2026-01-01T00:00:00.000Z", status), repoName: `example/${id}`, health };
}

function stubs(): Record<string, unknown> {
  const containers = CASES.map(({ id, health }) => containerFor(id, health));
  const result: Record<string, unknown> = { "/api/containers": containers };
  for (const container of containers) {
    result[`/api/containers/${container.id}`] = container;
    result[`/api/containers/${container.id}/code-status`] = {
      branch: "main",
      commitSha: "0000000",
      headSha: "0000000",
      orgName: null,
      repoName: null,
      provider: "github",
      currentTaskDescription: null,
      createdIssueUrl: null,
      isMaterialChange: null,
      reviewRequest: null,
      pipeline: null,
      warnings: [],
      updatedAt: "2026-01-01T00:00:00.000Z",
    };
    result[`/api/containers/${container.id}/instance-status`] = { state: "working", updatedAt: null, lastActivityAt: null };
  }
  return result;
}

describe("GPU state on the container card", () => {
  let harness: ClientAppHarness;
  let page: Page;

  before(async () => {
    harness = await startClientApp(stubs());
    page = await harness.browser.newPage();
    await page.goto(`${harness.origin}/`, { waitUntil: "domcontentloaded" });
    await page.locator("article").nth(CASES.length - 1).waitFor({ timeout: 10_000 });
  });

  after(async () => {
    await harness.stop();
  });

  function healthDot(id: string) {
    return page
      .locator("article", { hasText: `example/${id}` })
      .locator('[title^="Running ·"], [title="Container offline"]');
  }

  for (const { id, title } of CASES) {
    test(`${id} reads "${title}"`, async () => {
      assert.equal(await healthDot(id).getAttribute("title"), title);
    });
  }

  test("a GPU lost while the card is open is shown without a reload", async () => {
    harness.sendEvent("container-updated", containerFor("gpu-ready", { container: "running", agent: "healthy", gpu: "unhealthy" }));

    await healthDot("gpu-ready").getByText("Running · GPU unavailable").waitFor({ timeout: 10_000 });
  });

  test("no request went unstubbed", () => {
    assert.deepEqual(harness.unstubbedRequests, []);
  });
});
