import { after, before, describe, test } from "node:test";
import assert from "node:assert/strict";
import type { Page, Route } from "playwright";
import type { CreateTaskFromTextRequest, CreateTasksRequest, CreateTasksResponse, RepoWorkItem } from "./helpers/protocol.ts";
import { startClientApp, type ClientAppHarness } from "./helpers/client-app-harness.ts";
import { makeTask } from "./helpers/task-fixture.ts";

function workItem(number: number): RepoWorkItem {
  return {
    id: String(number),
    reference: `#${number}`,
    title: `Issue ${number}`,
    url: `https://github.com/example/repo/issues/${number}`,
    body: null,
    kind: "issue",
  };
}

interface CreateBackend {
  fromText: CreateTaskFromTextRequest[];
  bulk: CreateTasksRequest[];
  failingWorkItemIds: Set<string>;
}

async function installCreateBackend(page: Page, items: RepoWorkItem[]): Promise<CreateBackend> {
  const backend: CreateBackend = { fromText: [], bulk: [], failingWorkItemIds: new Set() };
  const json = (route: Route, status: number, body: unknown) =>
    route.fulfill({ status, contentType: "application/json", body: JSON.stringify(body) });

  await page.route("**/api/repo-work-items**", async (route) => {
    await json(route, 200, { items });
  });

  await page.route("**/api/tasks/from-text", async (route) => {
    const body = route.request().postDataJSON() as CreateTaskFromTextRequest;
    backend.fromText.push(body);
    await json(route, 201, {
      ...makeTask(`text-${backend.fromText.length}`, "spawning", "2026-02-01T00:00:00.000Z"),
      workItem: null,
      sourceText: body.text,
    });
  });

  await page.route("**/api/tasks", async (route) => {
    if (route.request().method() !== "POST") {
      await route.fallback();
      return;
    }
    const body = route.request().postDataJSON() as CreateTasksRequest;
    backend.bulk.push(body);
    const response: CreateTasksResponse = { tasks: [], errors: [] };
    for (const id of body.workItemIds) {
      if (backend.failingWorkItemIds.has(id)) {
        response.errors.push({ workItemId: id, error: `Work item already has a live task (${id})` });
      } else {
        const item = items.find((candidate) => candidate.id === id)!;
        response.tasks.push({ ...makeTask(`wi-${id}`, "spawning", "2026-02-01T00:00:00.000Z"), workItem: item });
      }
    }
    await json(route, response.errors.length === 0 ? 201 : 207, response);
  });

  return backend;
}

describe("New Task modal stays open after creating", () => {
  let harness: ClientAppHarness;

  before(async () => {
    harness = await startClientApp({
      "/api/github/repos": {
        repos: [
          { fullName: "example/repo", description: null },
          { fullName: "example/other", description: null },
        ],
      },
    });
  });

  after(async () => {
    await harness.stop();
  });

  async function openModal(items: RepoWorkItem[] = []): Promise<{ page: Page; backend: CreateBackend }> {
    const page = await harness.browser.newPage();
    const backend = await installCreateBackend(page, items);
    await page.goto(`${harness.origin}/tasks`, { waitUntil: "networkidle" });
    await page.getByRole("button", { name: "New Task" }).click();
    await page.getByRole("button", { name: "From pasted text" }).waitFor({ timeout: 10_000 });
    return { page, backend };
  }

  const heading = (page: Page) => page.getByRole("heading", { name: "New Task" });
  const textArea = (page: Page) => page.getByPlaceholder("Describe the feature or fix...");

  async function clickAndAwait(page: Page, path: RegExp, button: ReturnType<Page["getByRole"]>) {
    await Promise.all([
      page.waitForResponse((response) => path.test(new URL(response.url()).pathname)),
      button.click(),
    ]);
  }

  test("creates from pasted text repeatedly, keeping the text, repository and configuration", async () => {
    const { page, backend } = await openModal();
    try {
      await page.getByRole("button", { name: /example\/repo/ }).click();
      await page.getByRole("button", { name: "From pasted text" }).click();
      await page.getByRole("combobox", { name: "Configuration" }).selectOption({ label: "Custom (one-off)…" });
      await page.getByRole("button", { name: "▸ Customise per step" }).click();
      await page.getByRole("combobox", { name: "Create issue" }).waitFor();
      assert.equal(await page.getByRole("button", { name: "Cancel", exact: true }).count(), 1);

      await textArea(page).fill("Add dark mode\nwith a toggle in the header");
      const create = page.getByRole("button", { name: "Create Task", exact: true });
      await clickAndAwait(page, /^\/api\/tasks\/from-text$/, create);

      const notice = page.getByRole("status");
      await notice.waitFor();
      assert.equal(await notice.textContent(), 'Created task for "Add dark mode"');
      assert.equal(await heading(page).isVisible(), true);
      assert.equal(await textArea(page).inputValue(), "Add dark mode\nwith a toggle in the header");
      assert.equal(await page.getByRole("combobox", { name: "Create issue" }).isVisible(), true);
      assert.equal(await page.getByRole("button", { name: "Cancel", exact: true }).count(), 0);
      assert.equal(await page.getByRole("button", { name: "Close", exact: true }).count(), 1);

      await textArea(page).fill("Add light mode");
      await clickAndAwait(page, /^\/api\/tasks\/from-text$/, create);
      await page.getByRole("status").filter({ hasText: 'Created task for "Add light mode"' }).waitFor();

      const request = { repoFullName: "example/repo", repoSource: "github", configName: "default", configByStep: {} };
      assert.deepEqual(backend.fromText, [
        { ...request, text: "Add dark mode\nwith a toggle in the header" },
        { ...request, text: "Add light mode" },
      ]);

      await page.getByRole("button", { name: "From work items" }).click();
      await page.getByRole("status").waitFor({ state: "detached" });
    } finally {
      await page.close();
    }
  });

  test("truncates a long first line in the confirmation", async () => {
    const { page } = await openModal();
    try {
      await page.getByRole("button", { name: /example\/repo/ }).click();
      await page.getByRole("button", { name: "From pasted text" }).click();
      await textArea(page).fill("x".repeat(80));
      await page.getByRole("button", { name: "Create Task", exact: true }).click();
      await page.getByRole("status").waitFor();
      assert.equal(await page.getByRole("status").textContent(), `Created task for "${"x".repeat(60)}…"`);
    } finally {
      await page.close();
    }
  });

  test("drops created work items, keeps unticked ones unticked, and returns to loading once all are used", async () => {
    const { page, backend } = await openModal([workItem(1), workItem(2), workItem(3)]);
    try {
      await page.getByRole("button", { name: /example\/repo/ }).click();
      await page.getByRole("button", { name: "Load Open Work Items" }).click();
      await page.getByRole("checkbox", { name: "#2 Issue 2" }).uncheck();
      await page.getByText("2 of 3 selected").waitFor();

      await clickAndAwait(page, /^\/api\/tasks$/, page.getByRole("button", { name: "Create 2 Tasks" }));
      const notice = page.getByRole("status");
      await notice.waitFor();
      assert.equal(await notice.textContent(), "Created 2 tasks");
      assert.equal(await heading(page).isVisible(), true);
      await page.getByText("0 of 1 selected").waitFor();
      assert.equal(await page.getByRole("checkbox").count(), 1);
      assert.equal(await page.getByRole("checkbox", { name: "#2 Issue 2" }).isChecked(), false);
      assert.equal(await page.getByRole("button", { name: "Create 0 Tasks" }).isDisabled(), true);

      await page.getByRole("checkbox", { name: "#2 Issue 2" }).check();
      await clickAndAwait(page, /^\/api\/tasks$/, page.getByRole("button", { name: "Create 1 Task" }));
      await page.getByRole("status").filter({ hasText: "Created 1 task" }).waitFor();
      await page.getByRole("button", { name: "Load Open Work Items" }).waitFor();

      assert.deepEqual(backend.bulk.map((request) => request.workItemIds), [["1", "3"], ["2"]]);
    } finally {
      await page.close();
    }
  });

  test("keeps failed work items listed with the error after a partial failure", async () => {
    const { page, backend } = await openModal([workItem(1), workItem(2)]);
    backend.failingWorkItemIds.add("2");
    try {
      await page.getByRole("button", { name: /example\/repo/ }).click();
      await page.getByRole("button", { name: "Load Open Work Items" }).click();
      await clickAndAwait(page, /^\/api\/tasks$/, page.getByRole("button", { name: "Create 2 Tasks" }));

      await page.getByText("Created 1 tasks; 1 failed: Work item already has a live task (2)").waitFor();
      assert.equal(await page.getByRole("status").textContent(), "Created 1 task");
      await page.getByText("1 of 1 selected").waitFor();
      assert.equal(await page.getByRole("checkbox", { name: "#1 Issue 1" }).count(), 0);
      assert.equal(await page.getByRole("checkbox", { name: "#2 Issue 2" }).isChecked(), true);
      assert.equal(await heading(page).isVisible(), true);
    } finally {
      await page.close();
    }
  });

  test("clears the confirmation when the repository changes", async () => {
    const { page } = await openModal();
    try {
      await page.getByRole("button", { name: /example\/repo/ }).click();
      await page.getByRole("button", { name: "From pasted text" }).click();
      await textArea(page).fill("Something");
      await page.getByRole("button", { name: "Create Task", exact: true }).click();
      await page.getByRole("status").waitFor();
      await page.getByRole("button", { name: /example\/other/ }).click();
      await page.getByRole("status").waitFor({ state: "detached" });
    } finally {
      await page.close();
    }
  });

  for (const [name, close] of [
    ["Escape", (page: Page) => page.keyboard.press("Escape")],
    ["the × button", (page: Page) => page.getByRole("button", { name: "×" }).click()],
    ["the backdrop", (page: Page) => page.mouse.click(2, 2)],
    ["the footer Close button", (page: Page) => page.getByRole("button", { name: "Close", exact: true }).click()],
  ] as const) {
    test(`closes with ${name} after creating`, async () => {
      const { page } = await openModal();
      try {
        await page.getByRole("button", { name: /example\/repo/ }).click();
        await page.getByRole("button", { name: "From pasted text" }).click();
        await textArea(page).fill("Something");
        await page.getByRole("button", { name: "Create Task", exact: true }).click();
        await page.getByRole("status").waitFor();
        await close(page);
        await heading(page).waitFor({ state: "detached" });
      } finally {
        await page.close();
      }
    });
  }
});
