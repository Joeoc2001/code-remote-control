import { after, before, describe, test } from "node:test";
import assert from "node:assert/strict";
import type { InstanceStatus } from "./helpers/protocol.js";
import { startClientApp, type ClientAppHarness } from "./helpers/client-app-harness.js";
import { makeContainer } from "./helpers/container-fixture.js";

const UPDATED_AT = "2026-08-30T10:00:00.000Z";

const CASES: Array<{ id: string; createdAt: string; status: InstanceStatus; label: string; colour: string }> = [
  { id: "aaaa000000000000", createdAt: "2026-08-30T09:06:00.000Z", status: { state: "working", updatedAt: UPDATED_AT, lastActivityAt: UPDATED_AT }, label: "Working", colour: "sky" },
  { id: "bbbb000000000000", createdAt: "2026-08-30T09:05:00.000Z", status: { state: "waiting", updatedAt: UPDATED_AT, lastActivityAt: UPDATED_AT }, label: "Waiting", colour: "amber" },
  {
    id: "cccc000000000000",
    createdAt: "2026-08-30T09:04:00.000Z",
    status: {
      state: "awaiting-background",
      pendingTasks: [
        { id: "bq17zaptz", kind: "shell", label: "Wait for the CI run" },
        { id: "agent-a1b", kind: "agent", label: "Review the diff" },
      ],
      updatedAt: UPDATED_AT, lastActivityAt: UPDATED_AT,
    },
    label: "Waiting on background tasks",
    colour: "violet",
  },
  { id: "dddd000000000000", createdAt: "2026-08-30T09:03:00.000Z", status: { state: "finished", updatedAt: UPDATED_AT, lastActivityAt: UPDATED_AT }, label: "Finished", colour: "emerald" },
];

const BACKGROUND_CASES: Array<{ id: string; createdAt: string; status: InstanceStatus; label: string }> = [
  {
    id: "eeee000000000000",
    createdAt: "2026-08-30T09:02:00.000Z",
    status: {
      state: "awaiting-background",
      pendingTasks: [
        { id: "bq17zaptz", kind: "shell", label: "Wait for the CI run" },
        { id: "b5nuwjv9p", kind: "shell", label: "npm run dev" },
      ],
      updatedAt: UPDATED_AT, lastActivityAt: UPDATED_AT,
    },
    label: "Waiting on shells",
  },
  {
    id: "ffff000000000000",
    createdAt: "2026-08-30T09:01:00.000Z",
    status: {
      state: "awaiting-background",
      pendingTasks: [
        { id: "agent-a1b", kind: "agent", label: "Review the diff" },
        { id: "remote-7", kind: "remote", label: "Remote work" },
      ],
      updatedAt: UPDATED_AT, lastActivityAt: UPDATED_AT,
    },
    label: "Waiting on agents",
  },
  {
    id: "abab000000000000",
    createdAt: "2026-08-30T09:00:00.000Z",
    status: {
      state: "awaiting-background",
      pendingTasks: [{ id: "bmd7gpnov", kind: "monitor", label: "Watch the build log" }],
      updatedAt: UPDATED_AT, lastActivityAt: UPDATED_AT,
    },
    label: "Waiting on shells",
  },
  {
    id: "acac000000000000",
    createdAt: "2026-08-30T08:59:00.000Z",
    status: {
      state: "awaiting-background",
      pendingTasks: [
        { id: "bmd7gpnov", kind: "monitor", label: "Watch the build log" },
        { id: "bq17zaptz", kind: "shell", label: "Wait for the CI run" },
      ],
      updatedAt: UPDATED_AT, lastActivityAt: UPDATED_AT,
    },
    label: "Waiting on shells",
  },
  {
    id: "adad000000000000",
    createdAt: "2026-08-30T08:58:00.000Z",
    status: {
      state: "awaiting-background",
      pendingTasks: [
        { id: "bmd7gpnov", kind: "monitor", label: "Watch the build log" },
        { id: "agent-a1b", kind: "agent", label: "Review the diff" },
      ],
      updatedAt: UPDATED_AT, lastActivityAt: UPDATED_AT,
    },
    label: "Waiting on background tasks",
  },
];

const stubs: Record<string, unknown> = {
  "/api/containers": [...CASES, ...BACKGROUND_CASES].map((entry) => makeContainer(entry.id, entry.createdAt)),
};
for (const entry of [...CASES, ...BACKGROUND_CASES]) {
  stubs[`/api/containers/${entry.id}`] = makeContainer(entry.id, entry.createdAt);
  stubs[`/api/containers/${entry.id}/instance-status`] = entry.status;
  stubs[`/api/containers/${entry.id}/code-status`] = {
    branch: "main",
    commitSha: "abc123",
    headSha: "abc123",
    orgName: "example",
    repoName: "repo",
    provider: "github",
    currentTaskDescription: "Address issue #98",
    reviewRequest: null,
    pipeline: null,
    warnings: [],
    updatedAt: UPDATED_AT, lastActivityAt: UPDATED_AT,
  };
}

describe("instance status badge", () => {
  let harness: ClientAppHarness;

  before(async () => {
    harness = await startClientApp(stubs);
  });

  after(async () => {
    await harness.stop();
  });

  async function badgeFor(id: string): Promise<{ text: string; className: string; title: string; color: string }> {
    const page = await harness.browser.newPage();
    try {
      await page.goto(`${harness.origin}/view/${id}`, { waitUntil: "networkidle" });
      const badge = page.locator(`span[title*="20"]`).filter({ hasText: /Working|Waiting|Finished/ }).first();
      await badge.waitFor({ timeout: 10_000 });
      return {
        text: ((await badge.textContent()) ?? "").trim(),
        className: (await badge.getAttribute("class")) ?? "",
        title: (await badge.getAttribute("title")) ?? "",
        color: await badge.evaluate((node) => getComputedStyle(node).color),
      };
    } finally {
      await page.close();
    }
  }

  for (const entry of CASES) {
    test(`renders a ${entry.colour} "${entry.label}" pill for the ${entry.status.state} state`, async () => {
      const badge = await badgeFor(entry.id);

      assert.equal(badge.text, entry.label);
      assert.match(badge.className, new RegExp(`bg-${entry.colour}-500/10`));
      assert.match(badge.className, new RegExp(`text-${entry.colour}-300`));
    });
  }

  test("every state is styled distinctly rather than sharing a fallback colour", async () => {
    const colors = [];
    for (const entry of CASES) colors.push((await badgeFor(entry.id)).color);

    assert.equal(new Set(colors).size, CASES.length, `expected distinct colours, got ${colors.join(", ")}`);
    for (const color of colors) assert.notEqual(color, "rgb(0, 0, 0)");
  });

  test("the waiting pill says what it is waiting for and since when", async () => {
    const badge = await badgeFor("bbbb000000000000");

    assert.match(badge.title, /^Waiting for your input since /);
    assert.ok(badge.title.includes(new Date(UPDATED_AT).toLocaleString()));
  });

  test("the awaiting-background pill distinguishes background work from user input", async () => {
    const badge = await badgeFor("cccc000000000000");

    assert.match(badge.title, /^Waiting on background tasks since /);
    assert.ok(badge.title.includes(new Date(UPDATED_AT).toLocaleString()));
  });

  test("the awaiting-background pill lists what each pending task is", async () => {
    const badge = await badgeFor("cccc000000000000");

    assert.match(badge.title, /\(Wait for the CI run; Review the diff\)$/);
  });

  for (const entry of BACKGROUND_CASES) {
    test(`the awaiting-background pill reads "${entry.label}" when only that kind of task is pending`, async () => {
      const badge = await badgeFor(entry.id);

      assert.equal(badge.text, entry.label);
      assert.match(badge.className, /bg-violet-500\/10/);
      assert.match(badge.title, new RegExp(`^${entry.label} since `));
    });
  }

  test("labels one badge per container on the containers list, with waiting and finished containers listed first", async () => {
    const page = await harness.browser.newPage();
    try {
      await page.goto(`${harness.origin}/`, { waitUntil: "networkidle" });
      const badges = page.locator("article span[title]").filter({ hasText: /Working|Waiting|Finished/ });
      await badges.first().waitFor({ state: "visible", timeout: 10_000 });

      assert.deepEqual(
        (await badges.allTextContents()).map((text) => text.trim()),
        ["Waiting", "Finished", "Working", "Waiting on background tasks", "Waiting on shells", "Waiting on agents", "Waiting on shells", "Waiting on shells", "Waiting on background tasks"],
      );
    } finally {
      await page.close();
    }
  });

  test("no unstubbed requests were made", () => {
    assert.deepEqual(harness.unstubbedRequests, []);
  });
});
