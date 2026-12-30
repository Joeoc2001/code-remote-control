import { after, before, describe, test } from "node:test";
import assert from "node:assert/strict";
import type { Page, Request, Route } from "playwright";
import { startClientApp, type ClientAppHarness } from "./helpers/client-app-harness.ts";
import { makeContainer } from "./helpers/container-fixture.ts";

describe("leaving a page while a request is in flight", () => {
  let harness: ClientAppHarness;

  before(async () => {
    harness = await startClientApp({ "/api/containers": [makeContainer("a", "2026-01-01T00:00:00.000Z", "exited")] });
  });

  after(async () => {
    await harness.stop();
  });

  async function leaveWhileHeld(options: {
    path: string;
    held: (request: Request) => boolean;
    act?: (page: Page) => Promise<void>;
    leave: (page: Page) => Promise<void>;
    arrived: (page: Page) => Promise<void>;
    reply: (route: Route) => Promise<void>;
  }): Promise<void> {
    const page = await harness.browser.newPage();
    try {
      const pageErrors: Error[] = [];
      page.on("pageerror", (error) => pageErrors.push(error));
      const holding = new Promise<Route>((resolve) => {
        void page.route(
          (url) => url.pathname.startsWith("/api/"),
          (route) => (options.held(route.request()) ? resolve(route) : route.fallback()),
        );
      });
      await page.goto(`${harness.origin}${options.path}`, { waitUntil: "domcontentloaded" });
      await options.act?.(page);
      const route = await holding;
      await options.leave(page);
      await options.arrived(page);
      const answered = page.waitForEvent("requestfinished", (request) => request === route.request());
      await options.reply(route);
      await answered;
      await page.waitForTimeout(200);
      assert.deepEqual(pageErrors, []);
    } finally {
      await page.close();
    }
  }

  test("the containers list arrives after the page was left", () =>
    leaveWhileHeld({
      path: "/",
      held: (request) => new URL(request.url()).pathname === "/api/containers",
      leave: (page) => page.getByRole("link", { name: "Tasks", exact: true }).first().click(),
      arrived: (page) => page.waitForURL("**/tasks"),
      reply: (route) => route.continue(),
    }));

  test("a task is resumed after its page was left", () =>
    leaveWhileHeld({
      path: "/tasks/task-1",
      held: (request) => request.method() === "PATCH",
      act: (page) => page.getByRole("button", { name: "Resume", exact: true }).click(),
      leave: (page) => page.getByRole("link", { name: "← All tasks" }).click(),
      arrived: (page) => page.waitForURL("**/tasks"),
      reply: async (route) => {
        const task = await (await fetch(`${harness.origin}/api/tasks/task-1`)).text();
        await route.fulfill({ contentType: "application/json", body: task });
      },
    }));
});
