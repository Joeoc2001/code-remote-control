import { after, before, describe, test } from "node:test";
import assert from "node:assert/strict";
import { createServer, get } from "node:http";
import type { AddressInfo } from "node:net";
import type { Page, Route } from "playwright";
import { startClientApp, type ClientAppHarness } from "./helpers/client-app-harness.ts";
import { makeContainer } from "./helpers/container-fixture.ts";

const CONTAINER = makeContainer("listed", "2026-01-01T00:00:00.000Z");
const STATUS_PATH = `/api/containers/${CONTAINER.id}/instance-status`;

const ABORTED = /timed out|abort/i;

const neverAnswer = () => {};

async function deleteAll(page: Page): Promise<void> {
  await page.getByRole("button", { name: "Delete All" }).click();
  await page.getByRole("dialog").getByRole("button", { name: "Delete All" }).click();
}

describe("requests that fail", () => {
  let harness: ClientAppHarness;

  before(async () => {
    harness = await startClientApp({
      "/api/containers": [CONTAINER],
      [STATUS_PATH]: { state: "working", updatedAt: "2026-01-01T00:00:00.000Z", lastActivityAt: "2026-01-01T00:00:00.000Z" },
    });
  });

  after(async () => {
    await harness.stop();
  });

  async function withHomePage(run: (page: Page) => Promise<void>, origin = harness.origin): Promise<void> {
    const page = await harness.browser.newPage();
    const pageErrors: Error[] = [];
    page.on("pageerror", (error) => pageErrors.push(error));
    await page.addInitScript(() => {
      const timeout = AbortSignal.timeout.bind(AbortSignal);
      AbortSignal.timeout = (ms) => timeout(Math.min(ms, 1000));
    });
    try {
      await page.goto(origin, { waitUntil: "networkidle" });
      await page.getByText("Working", { exact: true }).waitFor();
      await run(page);
      assert.deepEqual(pageErrors, []);
    } finally {
      await page.close();
    }
  }

  const REPLIES: Array<{ name: string; reply: (route: Route) => unknown; shown: string | RegExp }> = [
    {
      name: "the server's reason",
      reply: (route) => route.fulfill({ status: 401, json: { error: "Unauthorized" } }),
      shown: "Unauthorized",
    },
    {
      name: "the status of a failure that gives no reason",
      reply: (route) => route.fulfill({ status: 502, contentType: "text/html", body: "<h1>Bad gateway</h1>" }),
      shown: "The server answered with status 502",
    },
    {
      name: "each removal that failed",
      reply: (route) => route.fulfill({ status: 207, json: { removed: 1, errors: [{ id: "abc", error: "in use" }, { id: "def", error: "busy" }] } }),
      shown: "Failed to delete 2 containers: abc: in use; def: busy",
    },
    {
      name: "the browser's reason when the connection fails",
      reply: (route) => route.abort("connectionrefused"),
      shown: /fetch|load|connect/i,
    },
    { name: "that the request timed out", reply: neverAnswer, shown: ABORTED },
  ];

  for (const { name, reply, shown } of REPLIES) {
    test(`shows ${name}`, () =>
      withHomePage(async (page) => {
        await page.route("**/api/containers", (route) => (route.request().method() === "DELETE" ? reply(route) : route.fallback()));
        await deleteAll(page);
        await page.getByRole("dialog").getByText(shown).waitFor();
      }));
  }

  test("gives up on a reply whose body stalls", async () => {
    const proxy = createServer((incoming, outgoing) => {
      if (incoming.method === "DELETE") {
        outgoing.writeHead(500).write("{");
        return;
      }
      get(`${harness.origin}${incoming.url}`, (reply) => {
        outgoing.writeHead(reply.statusCode!, reply.headers);
        reply.pipe(outgoing);
      });
    }).listen(0);
    try {
      await withHomePage(async (page) => {
        await deleteAll(page);
        await page.getByRole("dialog").getByText(ABORTED).waitFor();
      }, `http://localhost:${(proxy.address() as AddressInfo).port}`);
    } finally {
      proxy.closeAllConnections();
      proxy.close();
    }
  });

  test("keeps a polled status while requests time out, and drops it once the server refuses", () =>
    withHomePage(async (page) => {
      const badge = page.getByText("Working", { exact: true });
      let unanswered = 0;
      await page.route(`**${STATUS_PATH}`, () => void (unanswered += 1));
      while (unanswered < 2) await page.waitForRequest(`**${STATUS_PATH}`);
      assert.equal(await badge.isVisible(), true);

      await page.unroute(`**${STATUS_PATH}`);
      await page.route(`**${STATUS_PATH}`, (route) => route.fulfill({ status: 500, json: { error: "broken" } }));
      await badge.waitFor({ state: "detached" });
    }));
});
