import { after, before, describe, test } from "node:test";
import assert from "node:assert/strict";
import type { Page, Route } from "playwright";
import type { ConfigTemplate, CreateTaskFromTextRequest, QuickPrompt, SaveConfigTemplateRequest, TaskStep } from "./helpers/protocol.ts";
import { builtInTemplatesFor, startClientApp, type ClientAppHarness } from "./helpers/client-app-harness.ts";
import { makeTask } from "./helpers/task-fixture.ts";

const CONFIGS = [
  { name: "default", agent: "claude" },
  { name: "big", agent: "antigravity" },
];

function allSteps(configName: string, overrides: Partial<Record<TaskStep, string>> = {}): Record<TaskStep, string> {
  return {
    create_issue: configName,
    implement: configName,
    fix_ci: configName,
    rebase: configName,
    review: configName,
    address_comments: configName,
    ...overrides,
  };
}

const SPLIT: ConfigTemplate = {
  id: "user-split",
  name: "Big reviews",
  configByStep: allSteps("default", { review: "big", address_comments: "big" }),
  builtIn: false,
};

interface TemplateBackend {
  templates: ConfigTemplate[];
  requests: Array<{ method: string; path: string; body: unknown }>;
}

async function installTemplateBackend(page: Page, userTemplates: ConfigTemplate[]): Promise<TemplateBackend> {
  const backend: TemplateBackend = { templates: [...builtInTemplatesFor(CONFIGS), ...userTemplates], requests: [] };
  const json = (route: Route, status: number, body?: unknown) =>
    route.fulfill({ status, contentType: "application/json", body: body === undefined ? "" : JSON.stringify(body) });

  await page.route("**/api/config-templates**", async (route) => {
    const request = route.request();
    const url = new URL(request.url());
    const method = request.method();
    const body = method === "GET" || method === "DELETE" ? undefined : request.postDataJSON();
    backend.requests.push({ method, path: url.pathname, body });
    const id = url.pathname.split("/")[3] ? decodeURIComponent(url.pathname.split("/")[3]) : null;

    if (method === "GET") {
      await json(route, 200, backend.templates);
      return;
    }
    const save = body as SaveConfigTemplateRequest | undefined;
    if (save && backend.templates.some((t) => t.id !== id && t.name.toLowerCase() === save.name.toLowerCase())) {
      await json(route, 409, { error: `A template named '${save.name}' already exists` });
      return;
    }
    if (method === "POST") {
      const created: ConfigTemplate = { id: `new-${backend.templates.length}`, ...save!, builtIn: false };
      backend.templates.push(created);
      await json(route, 201, created);
      return;
    }
    if (method === "PUT") {
      const updated: ConfigTemplate = { id: id!, ...save!, builtIn: false };
      backend.templates = backend.templates.map((t) => (t.id === id ? updated : t));
      await json(route, 200, updated);
      return;
    }
    if (method === "DELETE") {
      backend.templates = backend.templates.filter((t) => t.id !== id);
      await route.fulfill({ status: 204 });
      return;
    }
    await json(route, 500, { error: `unhandled ${method}` });
  });
  return backend;
}

describe("configuration templates", () => {
  let harness: ClientAppHarness;

  before(async () => {
    harness = await startClientApp({
      "/api/configs": { configurations: CONFIGS },
      "/api/github/repos": { repos: [{ fullName: "example/repo", description: null }] },
    });
  });

  after(async () => {
    await harness.stop();
  });

  describe("Templates page", () => {
    async function open(userTemplates: ConfigTemplate[]): Promise<{ page: Page; backend: TemplateBackend }> {
      const page = await harness.browser.newPage();
      const backend = await installTemplateBackend(page, userTemplates);
      await page.goto(`${harness.origin}/config-templates`, { waitUntil: "networkidle" });
      await page.getByRole("heading", { name: "New template" }).waitFor();
      return { page, backend };
    }

    const card = (page: Page, name: string) => page.getByRole("article", { name, exact: true });

    test("shows built-ins read-only with their per-step mapping and no edit or delete controls", async () => {
      const { page } = await open([SPLIT]);
      try {
        const builtIns = page.getByRole("region", { name: "Built-in templates" });
        for (const name of ["default", "big"]) {
          const builtIn = builtIns.getByRole("article", { name, exact: true });
          await builtIn.getByText("Built-in", { exact: true }).waitFor();
          assert.equal(await builtIn.getByRole("button").count(), 0, name);
        }
        assert.equal(await card(page, "big").getByText("big · Antigravity").count(), 6);

        const user = card(page, "Big reviews");
        assert.equal(await user.getByText("Built-in", { exact: true }).count(), 0);
        assert.equal(await user.getByRole("button", { name: "Edit" }).count(), 1);
        assert.equal(await user.getByRole("button", { name: "Delete" }).count(), 1);
        assert.equal(await user.getByText("big · Antigravity").count(), 2);
        assert.equal(await user.getByText("default · Claude Code").count(), 4);
      } finally {
        await page.close();
      }
    });

    test("creates a template with a configuration chosen for each of the six steps", async () => {
      const { page, backend } = await open([]);
      try {
        await page.getByText("No templates saved yet.").waitFor();
        const form = page.getByRole("region", { name: "New template" });
        assert.equal(await form.getByRole("combobox").count(), 6);
        await form.getByLabel("Name").fill("  Antigravity fixes  ");
        await form.getByRole("combobox", { name: "Fix CI" }).selectOption("big");
        await form.getByRole("combobox", { name: "Rebase" }).selectOption("big");
        await form.getByRole("button", { name: "Create template" }).click();

        await card(page, "Antigravity fixes").waitFor();
        assert.equal(await form.getByLabel("Name").inputValue(), "");
        assert.equal(await form.getByRole("combobox", { name: "Fix CI" }).inputValue(), "default");
        assert.deepEqual(
          backend.requests.filter((r) => r.method === "POST").map((r) => r.body),
          [{ name: "Antigravity fixes", configByStep: allSteps("default", { fix_ci: "big", rebase: "big" }) }],
        );
      } finally {
        await page.close();
      }
    });

    test("shows the server's error when a name is already taken", async () => {
      const { page } = await open([]);
      try {
        const form = page.getByRole("region", { name: "New template" });
        await form.getByLabel("Name").fill("Default");
        await form.getByRole("button", { name: "Create template" }).click();
        await form.getByRole("alert").getByText("A template named 'Default' already exists").waitFor();
        assert.equal(await form.getByLabel("Name").inputValue(), "Default");
      } finally {
        await page.close();
      }
    });

    test("edits a user template's name and mapping", async () => {
      const { page, backend } = await open([SPLIT]);
      try {
        await card(page, "Big reviews").getByRole("button", { name: "Edit" }).click();
        const editing = card(page, "Big reviews");
        assert.equal(await editing.getByRole("combobox", { name: "Review" }).inputValue(), "big");
        await editing.getByLabel("Name").fill("Big everything");
        await editing.getByRole("combobox", { name: "Implement" }).selectOption("big");
        await editing.getByRole("button", { name: "Save template" }).click();

        const saved = card(page, "Big everything");
        await saved.getByRole("button", { name: "Edit" }).waitFor();
        assert.equal(await saved.getByText("big · Antigravity").count(), 3);
        assert.deepEqual(
          backend.requests.filter((r) => r.method === "PUT"),
          [
            {
              method: "PUT",
              path: "/api/config-templates/user-split",
              body: { name: "Big everything", configByStep: { ...SPLIT.configByStep, implement: "big" } },
            },
          ],
        );
      } finally {
        await page.close();
      }
    });

    test("deletes a user template after confirmation", async () => {
      const { page, backend } = await open([SPLIT]);
      try {
        page.on("dialog", (dialog) => void dialog.accept());
        await card(page, "Big reviews").getByRole("button", { name: "Delete" }).click();
        await card(page, "Big reviews").waitFor({ state: "detached" });
        await page.getByText("No templates saved yet.").waitFor();
        assert.deepEqual(
          backend.requests.filter((r) => r.method === "DELETE").map((r) => r.path),
          ["/api/config-templates/user-split"],
        );
      } finally {
        await page.close();
      }
    });
  });

  describe("New Task modal", () => {
    async function openFromText(): Promise<{ page: Page; creates: CreateTaskFromTextRequest[] }> {
      const page = await harness.browser.newPage();
      await installTemplateBackend(page, [SPLIT]);
      const creates: CreateTaskFromTextRequest[] = [];
      await page.route("**/api/tasks/from-text", async (route) => {
        creates.push(route.request().postDataJSON() as CreateTaskFromTextRequest);
        await route.fulfill({
          status: 201,
          contentType: "application/json",
          body: JSON.stringify({ ...makeTask("created", "spawning", "2026-02-01T00:00:00.000Z"), workItem: null }),
        });
      });
      await page.goto(`${harness.origin}/tasks`, { waitUntil: "networkidle" });
      await page.getByRole("button", { name: "New Task" }).click();
      await page.getByRole("button", { name: "From pasted text" }).click();
      await page.getByRole("button", { name: /example\/repo/ }).click();
      await page.getByPlaceholder("Describe the feature or fix...").fill("Add a widget");
      return { page, creates };
    }

    async function submit(page: Page): Promise<void> {
      await page.getByRole("button", { name: "Create Task", exact: true }).click();
      await page.getByRole("status").waitFor();
    }

    test("defaults to the first configuration's built-in template, listed like the configuration dropdown", async () => {
      const { page, creates } = await openFromText();
      try {
        const picker = page.getByRole("combobox", { name: "Configuration" });
        assert.equal(await picker.inputValue(), "builtin:default");
        assert.deepEqual(
          await picker.locator("option").allTextContents(),
          ["default · Claude Code", "big · Antigravity", "Big reviews", "Custom (one-off)…"],
        );
        assert.equal(await page.getByRole("button", { name: "▸ Customise per step" }).count(), 0);
        await submit(page);
        assert.deepEqual(creates, [
          { repoFullName: "example/repo", repoSource: "github", text: "Add a widget", templateId: "builtin:default" },
        ]);
      } finally {
        await page.close();
      }
    });

    test("submits a chosen user template by id and summarises its mapping", async () => {
      const { page, creates } = await openFromText();
      try {
        await page.getByRole("combobox", { name: "Configuration" }).selectOption({ label: "Big reviews" });
        assert.equal(
          await page.getByTestId("template-summary").textContent(),
          "default (Review: big, Address comments: big)",
        );
        await submit(page);
        assert.deepEqual(creates, [
          { repoFullName: "example/repo", repoSource: "github", text: "Add a widget", templateId: "user-split" },
        ]);
      } finally {
        await page.close();
      }
    });

    test("switching to a one-off configuration starts from the chosen template's mapping", async () => {
      const { page, creates } = await openFromText();
      try {
        const picker = page.getByRole("combobox", { name: "Configuration" });
        await picker.selectOption({ label: "Big reviews" });
        await picker.selectOption({ label: "Custom (one-off)…" });
        assert.equal(await page.getByRole("combobox", { name: "Base for every step" }).inputValue(), "default");
        assert.equal(await page.getByRole("combobox", { name: "Review" }).inputValue(), "big");
        await page.getByRole("combobox", { name: "Fix CI" }).selectOption("big");
        await submit(page);
        assert.deepEqual(creates, [
          {
            repoFullName: "example/repo",
            repoSource: "github",
            text: "Add a widget",
            configName: "default",
            configByStep: { fix_ci: "big", review: "big", address_comments: "big" },
          },
        ]);
      } finally {
        await page.close();
      }
    });
  });

  describe("Quick-prompts page", () => {
    function prompt(id: string, text: string, configByStep: Record<TaskStep, string>): QuickPrompt {
      return {
        id,
        repoSource: "github",
        repoFullName: "example/repo",
        text,
        createdAt: "2026-01-01T00:00:00.000Z",
        perpetual: false,
        configByStep,
        reviewRequestIds: [],
        lastLaunchedAt: null,
        error: null,
      };
    }

    test("preselects the template whose mapping a prompt stores, else a one-off with the stored values", async () => {
      const page = await harness.browser.newPage();
      await installTemplateBackend(page, [SPLIT]);
      const launches: unknown[] = [];
      await page.route("**/api/quick-prompts**", async (route) => {
        const url = new URL(route.request().url());
        if (route.request().method() === "POST" && url.pathname.endsWith("/tasks")) {
          launches.push(route.request().postDataJSON());
          await route.fulfill({
            status: 201,
            contentType: "application/json",
            body: JSON.stringify({ ...makeTask("launched", "spawning", "2026-02-01T00:00:00.000Z"), workItem: null }),
          });
          return;
        }
        await route.fulfill({
          status: 200,
          contentType: "application/json",
          body: JSON.stringify([
            prompt("a", "Matches template", SPLIT.configByStep),
            prompt("b", "Matches built-in", allSteps("big")),
            prompt("c", "Matches nothing", allSteps("big", { rebase: "default" })),
          ]),
        });
      });
      try {
        await page.goto(`${harness.origin}/quick-prompts`, { waitUntil: "networkidle" });
        const row = (text: string) => page.getByRole("article", { name: text });

        await row("Matches template").getByText("Edit configuration").click();
        assert.equal(await row("Matches template").getByRole("combobox", { name: "Configuration" }).inputValue(), "user-split");
        const launch = (text: string) =>
          Promise.all([
            page.waitForResponse((response) => response.url().endsWith("/tasks") && response.request().method() === "POST"),
            row(text).getByRole("button", { name: "Launch now" }).click(),
          ]);
        await launch("Matches template");

        await row("Matches built-in").getByText("Edit configuration").click();
        assert.equal(await row("Matches built-in").getByRole("combobox", { name: "Configuration" }).inputValue(), "builtin:big");

        const custom = row("Matches nothing");
        await custom.getByText("Edit configuration").click();
        assert.equal(await custom.getByRole("combobox", { name: "Configuration" }).inputValue(), "custom");
        assert.equal(await custom.getByRole("combobox", { name: "Base for every step" }).inputValue(), "big");
        assert.equal(await custom.getByRole("combobox", { name: "Rebase" }).inputValue(), "default");
        await launch("Matches nothing");

        assert.deepEqual(launches, [{ templateId: "user-split" }, { configName: "big", configByStep: { rebase: "default" } }]);
      } finally {
        await page.close();
      }
    });

    test("keeps an unsaved configuration choice across a server restart with unchanged data", async () => {
      const page = await harness.browser.newPage();
      const backend = await installTemplateBackend(page, [SPLIT]);
      await page.route("**/api/quick-prompts**", (route) =>
        route.fulfill({
          status: 200,
          contentType: "application/json",
          body: JSON.stringify([prompt("a", "Unsaved choice", allSteps("default"))]),
        }),
      );
      try {
        await page.goto(`${harness.origin}/quick-prompts`, { waitUntil: "networkidle" });
        const row = page.getByRole("article", { name: "Unsaved choice" });
        await row.getByText("Edit configuration").click();
        const picker = row.getByRole("combobox", { name: "Configuration" });
        assert.equal(await picker.inputValue(), "builtin:default");
        await picker.selectOption({ label: "Big reviews" });
        await picker.selectOption({ label: "Custom (one-off)…" });
        await row.getByRole("combobox", { name: "Fix CI" }).selectOption("big");

        const templateFetches = () => backend.requests.filter((r) => r.method === "GET").length;
        const fetchesBeforeDrop = templateFetches();
        await harness.restartServer();
        const deadline = Date.now() + 15000;
        while (templateFetches() === fetchesBeforeDrop) {
          assert.ok(Date.now() < deadline, "reconnecting did not refetch the templates");
          await page.waitForTimeout(100);
        }
        await page.waitForLoadState("networkidle");

        assert.equal(await picker.inputValue(), "custom");
        assert.equal(await row.getByRole("combobox", { name: "Fix CI" }).inputValue(), "big");
        assert.equal(await row.getByRole("combobox", { name: "Review" }).inputValue(), "big");
      } finally {
        await page.close();
      }
    });
  });

  test("every API request the pages make is stubbed", () => {
    assert.deepEqual(harness.unstubbedRequests, []);
  });
});
