import { after, before, describe, test } from "node:test";
import assert from "node:assert/strict";
import { startClientApp, type ClientAppHarness } from "./helpers/client-app-harness.ts";
import { makeContainer } from "./helpers/container-fixture.ts";

const CONTAINER = {
  ...makeContainer("a", "2026-01-01T00:00:00.000Z", "exited"),
  repoName: "example/a-very-long-repository-name-that-goes-on",
};

describe("container card layout", () => {
  let harness: ClientAppHarness;

  before(async () => {
    harness = await startClientApp({
      "/api/containers": [CONTAINER],
      "/api/containers/a/code-status": {
        branch: "main",
        commitSha: "0000000",
        headSha: "0000000",
        orgName: null,
        repoName: null,
        currentTaskDescription: null,
        reviewRequest: null,
      },
    });
  });

  after(async () => {
    await harness.stop();
  });

  for (const width of [320, 390, 1280]) {
    test(`keeps the delete button clear of the logs link at ${width}px`, async () => {
      const page = await harness.browser.newPage({ viewport: { width, height: 844 } });
      page.setDefaultTimeout(10_000);
      try {
        await page.goto(`${harness.origin}/`, { waitUntil: "networkidle" });
        const card = page.locator("article");
        await card.getByText("Container offline").waitFor();
        const logs = (await card.getByRole("link", { name: "Logs" }).boundingBox())!;
        const remove = (await card.getByRole("button", { name: "Delete container" }).boundingBox())!;
        const bounds = (await card.boundingBox())!;

        assert.ok(logs.y + logs.height <= remove.y, `logs ${JSON.stringify(logs)}, delete ${JSON.stringify(remove)}`);
        assert.ok(remove.y + remove.height <= bounds.y + bounds.height, "the delete button leaves the card");
        assert.ok(remove.x + remove.width <= bounds.x + bounds.width, "the delete button leaves the card");
      } finally {
        await page.close();
      }
    });
  }
});
