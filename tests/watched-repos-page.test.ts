import { after, before, describe, test } from "node:test";
import assert from "node:assert/strict";
import type { Locator, Page, Route } from "playwright";
import type { CreateWatchedRepoRequest, Task, TaskStep, UpdateWatchedRepoRequest, WatchedRepo } from "./helpers/protocol.ts";
import { TASK_STEPS } from "./helpers/protocol.ts";
import { startClientApp, type ClientAppHarness } from "./helpers/client-app-harness.ts";
import { makeTask } from "./helpers/task-fixture.ts";

const allSteps = (configName: string) =>
  Object.fromEntries(TASK_STEPS.map((step) => [step, configName])) as Record<TaskStep, string>;

function makeWatch(id: string, overrides: Partial<WatchedRepo> = {}): WatchedRepo {
  return {
    id,
    repoSource: "github",
    repoFullName: "example/repo",
    createdAt: "2026-01-01T00:00:00.000Z",
    configByStep: allSteps("default"),
    paused: false,
    seenReviewRequestIds: [],
    pendingSince: {},
    lastCheckedAt: null,
    error: null,
    ...overrides,
  };
}

function makeWatchedTask(overrides: Partial<Task> = {}): Task {
  return {
    ...makeTask("watched-task", "waiting_ci", "2026-01-01T00:00:00.000Z"),
    workItem: null,
    watchedRepoId: "a",
    reviewRequest: { id: "12", url: "https://example.test/pull/12", sourceBranch: "feature" },
    ...overrides,
  };
}

interface Recorded {
  method: string;
  path: string;
  body: unknown;
}

async function installBackend(page: Page, initial: WatchedRepo[]): Promise<Recorded[]> {
  let watches = [...initial];
  const mutations: Recorded[] = [];
  const json = (route: Route, status: number, body: unknown) =>
    route.fulfill({ status, contentType: "application/json", body: JSON.stringify(body) });

  await page.route("**/api/watched-repos**", async (route) => {
    const request = route.request();
    const method = request.method();
    const { pathname } = new URL(request.url());
    if (method === "GET") return json(route, 200, watches);

    const body = method === "DELETE" ? undefined : request.postDataJSON();
    mutations.push({ method, path: pathname, body });
    const configOf = (choice: { templateId?: string }) => allSteps(choice.templateId!.replace(/^builtin:/, ""));

    if (method === "POST") {
      const { repoSource, repoFullName, templateId } = body as CreateWatchedRepoRequest;
      if (repoFullName === "example/unlistable") return json(route, 502, { error: "Could not list the open PRs/MRs" });
      const created = makeWatch("created", { repoSource, repoFullName, configByStep: configOf({ templateId }) });
      watches.push(created);
      return json(route, 201, created);
    }
    const watch = watches.find(({ id }) => id === pathname.split("/").at(-1));
    if (!watch) return json(route, 404, { error: "Watched repository not found" });
    if (method === "DELETE") {
      watches = watches.filter((candidate) => candidate !== watch);
      return route.fulfill({ status: 204 });
    }
    const { paused, templateId } = body as UpdateWatchedRepoRequest;
    const updated = {
      ...watch,
      paused: paused ?? watch.paused,
      configByStep: templateId ? configOf({ templateId }) : watch.configByStep,
    };
    watches = watches.map((candidate) => (candidate === watch ? updated : candidate));
    return json(route, 200, updated);
  });
  return mutations;
}

describe("Watched page", () => {
  let harness: ClientAppHarness;

  before(async () => {
    harness = await startClientApp({
      "/api/configs": { configurations: [{ name: "default", agent: "claude" }, { name: "big", agent: "claude" }] },
      "/api/github/repos": {
        repos: ["repo", "other", "unlistable"].map((name) => ({ fullName: `example/${name}`, description: null })),
      },
      "/api/tasks": [makeWatchedTask()],
      "/api/tasks/watched-task": makeWatchedTask(),
    });
  });

  after(async () => {
    await harness.stop();
  });

  async function open(watches: WatchedRepo[], hash = ""): Promise<{ page: Page; mutations: Recorded[] }> {
    const page = await harness.browser.newPage();
    page.setDefaultTimeout(10_000);
    const mutations = await installBackend(page, watches);
    await page.goto(`${harness.origin}/watched-repos${hash}`, { waitUntil: "networkidle" });
    await page.getByRole("region", { name: "Watch a repository" }).waitFor();
    return { page, mutations };
  }

  const row = (page: Page, repo: string) => page.getByRole("article", { name: repo, exact: true });

  test("lists watches with their configuration, pending PRs/MRs, last check and error", async () => {
    const { page } = await open([
      makeWatch("a", { configByStep: { ...allSteps("default"), review: "big" }, pendingSince: { "12": "2026-01-02T00:00:00.000Z" } }),
      makeWatch("b", { repoFullName: "example/other", lastCheckedAt: "2026-01-02T00:00:00.000Z", error: "rate limited" }),
    ]);
    try {
      assert.deepEqual(
        await page.getByRole("article").evaluateAll((els) => els.map((el) => el.getAttribute("aria-label"))),
        ["example/other", "example/repo"],
      );
      const first = row(page, "example/repo");
      assert.equal(await first.getByTestId("stored-config").textContent(), "default (Review: big)");
      assert.match((await first.getByTestId("pending").textContent())!, /^#12 \(since .+\)$/);
      await first.getByText("Never", { exact: true }).waitFor();
      const second = row(page, "example/other");
      await second.getByText("rate limited").waitFor();
      assert.equal(await second.getByText("Never", { exact: true }).count(), 0);
      assert.equal(await second.getByTestId("pending").count(), 0);
    } finally {
      await page.close();
    }
  });

  test("adds a watch with the chosen configuration and refuses a second one for the same repository", async () => {
    const { page, mutations } = await open([]);
    try {
      await page.getByText("No watched repositories yet").waitFor();
      const add = page.getByRole("button", { name: "Watch repository" });
      assert.equal(await add.isDisabled(), true);
      await page.getByRole("button", { name: /example\/other/ }).click();
      await page.getByRole("combobox", { name: "Configuration" }).selectOption("builtin:big");
      await add.click();
      assert.equal(await row(page, "example/other").getByTestId("stored-config").textContent(), "big");
      assert.deepEqual(mutations, [
        {
          method: "POST",
          path: "/api/watched-repos",
          body: { repoFullName: "example/other", repoSource: "github", templateId: "builtin:big" },
        },
      ]);

      await page.getByRole("button", { name: /example\/other/ }).click();
      await page.getByText("This repository is already watched.").waitFor();
      assert.equal(await add.isDisabled(), true);
    } finally {
      await page.close();
    }
  });

  test("marks the selected and hovered repositories with colours that differ from the card", async () => {
    const { page } = await open([]);
    try {
      const background = (locator: Locator) => locator.evaluate((node) => getComputedStyle(node).backgroundColor);
      const card = await background(page.getByRole("region", { name: "Watch a repository" }));
      const selected = page.getByRole("button", { name: /example\/other/ });
      const hovered = page.getByRole("button", { name: /example\/repo/ });
      assert.equal(await selected.getAttribute("aria-pressed"), "false");
      const idle = await background(hovered);

      await selected.click();
      await hovered.hover();

      assert.equal(await selected.getAttribute("aria-pressed"), "true");
      assert.equal(await hovered.getAttribute("aria-pressed"), "false");
      const colours = [card, idle, await background(selected), await background(hovered)];
      assert.equal(new Set(colours).size, colours.length, `expected distinct colours, got ${colours.join(", ")}`);
    } finally {
      await page.close();
    }
  });

  test("shows the server's error when a repository cannot be watched", async () => {
    const { page } = await open([]);
    try {
      await page.getByRole("button", { name: /example\/unlistable/ }).click();
      await page.getByRole("button", { name: "Watch repository" }).click();
      await page.getByRole("alert").getByText("Could not list the open PRs/MRs").waitFor();
      assert.equal(await page.getByRole("article").count(), 0);
    } finally {
      await page.close();
    }
  });

  test("pauses, reconfigures and deletes a watch", async () => {
    const { page, mutations } = await open([makeWatch("a")]);
    try {
      const watch = row(page, "example/repo");
      await watch.getByRole("switch", { name: "Paused" }).click();
      await watch.getByText("PRs/MRs opened while paused get a task when you unpause.").waitFor();
      assert.equal(await watch.getByRole("switch", { name: "Paused" }).isChecked(), true);

      await watch.getByText("Edit configuration").click();
      await watch.getByRole("combobox", { name: "Configuration" }).selectOption("builtin:big");
      await watch.getByRole("button", { name: "Save configuration" }).click();
      await watch.getByTestId("stored-config").filter({ hasText: /^big$/ }).waitFor();

      await watch.getByRole("button", { name: "Stop watching" }).click();
      await page.getByText("Stop watching example/repo? Tasks it already started are kept.").waitFor();
      assert.equal(mutations.length, 2);
      await page.getByRole("button", { name: "Stop watching" }).last().click();
      await watch.waitFor({ state: "detached" });
      assert.deepEqual(mutations, [
        { method: "PATCH", path: "/api/watched-repos/a", body: { paused: true } },
        { method: "PATCH", path: "/api/watched-repos/a", body: { templateId: "builtin:big" } },
        { method: "DELETE", path: "/api/watched-repos/a", body: undefined },
      ]);
    } finally {
      await page.close();
    }
  });

  test("follows live updates from the event stream", async () => {
    const { page } = await open([makeWatch("a")]);
    try {
      harness.sendEvent("watched-repo-updated", makeWatch("a", { error: "Live error" }));
      await row(page, "example/repo").getByText("Live error").waitFor();
      harness.sendEvent("watched-repo-updated", makeWatch("b", { repoFullName: "example/other" }));
      await row(page, "example/other").waitFor();
      harness.sendEvent("watched-repo-removed", { id: "a" });
      await row(page, "example/repo").waitFor({ state: "detached" });
    } finally {
      await page.close();
    }
  });

  for (const path of ["/tasks", "/tasks/watched-task"]) {
    test(`${path} titles a watched task by its PR/MR and links to its watch`, async () => {
      const page = await harness.browser.newPage();
      page.setDefaultTimeout(10_000);
      try {
        await installBackend(page, [makeWatch("a"), makeWatch("b", { repoFullName: "example/other" })]);
        await page.goto(`${harness.origin}${path}`, { waitUntil: "networkidle" });
        await page.getByRole("heading", { name: "PR #12 feature" }).waitFor();
        if (path !== "/tasks") {
          assert.equal(
            await page.getByRole("link", { name: "PR #12 feature" }).getAttribute("href"),
            "https://example.test/pull/12",
          );
        }
        await page.locator("main").getByRole("link", { name: "Watched", exact: true }).click();
        await page.waitForURL((url) => url.pathname === "/watched-repos" && url.hash === "#a");
        await row(page, "example/repo").waitFor();
        assert.deepEqual(
          await page.locator("article[data-highlighted]").evaluateAll((rows) => rows.map((highlighted) => highlighted.id)),
          ["a"],
        );
      } finally {
        await page.close();
      }
    });
  }

  test("every API request the page makes is stubbed", () => {
    assert.deepEqual(harness.unstubbedRequests, []);
  });
});
