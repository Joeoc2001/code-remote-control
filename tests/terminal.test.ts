import { after, before, describe, test } from "node:test";
import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import { mkdtempSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import type { Page } from "playwright";
import { startClientApp, type ClientAppHarness } from "./helpers/client-app-harness.ts";
import { makeContainer } from "./helpers/container-fixture.ts";
import { attachTmux } from "./helpers/tmux-terminal.ts";

const CONTAINER_ID = "d".repeat(64);
const SESSION = "crc-browser-test";

describe("the terminal page, attached to a real tmux session", () => {
  let harness: ClientAppHarness;
  let directory: string;
  let env: NodeJS.ProcessEnv;
  let attachable: Promise<void> = Promise.resolve();
  let attachRequests = 0;

  function tmux(...args: string[]): string {
    return execFileSync("tmux", args, { env: { ...env, LC_ALL: "C.UTF-8" }, encoding: "utf-8" }).trim();
  }

  function startSession(greeting: string): void {
    tmux("-f", "/dev/null", "new-session", "-d", "-s", SESSION, "sh", "-c", `printf '${greeting}\\n'; exec cat`);
    tmux("set", "-g", "status", "off");
  }

  const clients = () => tmux("list-clients", "-F", "#{client_width}x#{client_height}").split("\n").filter(Boolean);

  async function until(condition: () => boolean, what: string): Promise<void> {
    const deadline = Date.now() + 10000;
    while (!condition()) {
      assert.ok(Date.now() < deadline, `timed out waiting for ${what}`);
      await new Promise((resolve) => setTimeout(resolve, 50));
    }
  }

  const screen = (page: Page) => page.locator(".xterm-rows");

  async function openTerminal(viewport = { width: 1280, height: 800 }): Promise<Page> {
    const page = await harness.browser.newPage({ viewport });
    await page.goto(`${harness.origin}/view/${CONTAINER_ID}`);
    return page;
  }

  before(async () => {
    directory = mkdtempSync(join(tmpdir(), "crc-terminal-"));
    env = { PATH: process.env.PATH, HOME: directory, TMUX_TMPDIR: directory };
    startSession("agent ready ✻");
    harness = await startClientApp(
      {
        [`/api/containers/${CONTAINER_ID}`]: { ...makeContainer("terminal", "2026-01-01T00:00:00.000Z"), id: CONTAINER_ID },
        [`/api/containers/${CONTAINER_ID}/code-status`]: { currentTaskDescription: "A task", warnings: [] },
        [`/api/containers/${CONTAINER_ID}/instance-status`]: { state: "working", updatedAt: null, lastActivityAt: null },
      },
      {
        attachTerminal: async (_id, size) => {
          attachRequests += 1;
          await attachable;
          return attachTmux(SESSION, size, env);
        },
      },
    );
  });

  after(async () => {
    await harness.stop();
    tmux("kill-server");
    rmSync(directory, { recursive: true, force: true });
  });

  test("draws the session, sends keystrokes, follows the page's size and detaches on leaving", async () => {
    const page = await openTerminal();
    await screen(page).getByText("agent ready ✻").waitFor();

    await page.keyboard.type("hello from the browser");
    await page.keyboard.press("Enter");
    await until(() => tmux("capture-pane", "-p", "-t", SESSION).split("hello from the browser").length === 3, "the input and its echo");
    await screen(page).getByText("hello from the browser").nth(1).waitFor();

    const [wide] = clients();
    await page.setViewportSize({ width: 600, height: 500 });
    await until(() => clients()[0] !== wide, "tmux to be resized");
    const [cols, rows] = clients()[0].split("x").map(Number);
    assert.ok(cols < Number(wide.split("x")[0]) && rows < Number(wide.split("x")[1]), `${wide} became ${clients()[0]}`);
    assert.equal(await page.locator(".xterm-rows > div").count(), rows);

    await page.getByText("← Back").click();
    await until(() => clients().length === 0, "tmux to be detached");
    await page.close();
  });

  test("uses the page's latest size when it changes while the terminal is opening", async () => {
    let allowAttach = (): void => {};
    attachable = new Promise((resolve) => (allowAttach = resolve));
    const requestsBefore = attachRequests;
    const page = await openTerminal();
    await until(() => attachRequests > requestsBefore, "the terminal to start opening");
    const rowElements = page.locator(".xterm-rows > div");
    const initialRows = await rowElements.count();

    await page.setViewportSize({ width: 600, height: 500 });
    await page.waitForFunction((rows) => document.querySelectorAll(".xterm-rows > div").length < rows, initialRows);
    const resizedRows = await rowElements.count();
    allowAttach();

    await screen(page).getByText("agent ready ✻").waitFor();
    await until(() => clients()[0]?.endsWith(`x${resizedRows}`), "tmux to take the latest size");
    await page.close();
    await until(() => clients().length === 0, "tmux to be detached");
  });

  test("keeps the terminal inside a phone's screen without zooming on focus", async () => {
    const page = await openTerminal({ width: 390, height: 844 });
    await screen(page).getByText("agent ready").waitFor();
    const { overflow, fontSize } = await page.evaluate(() => ({
      overflow: document.documentElement.scrollWidth - innerWidth,
      fontSize: parseFloat(getComputedStyle(document.querySelector(".xterm-helper-textarea")!).fontSize),
    }));
    assert.equal(overflow, 0);
    assert.ok(fontSize >= 16, `iOS zooms into a ${fontSize}px input`);
    await page.close();
  });

  test("re-attaches after losing the server, leaving one tmux client", async () => {
    const page = await openTerminal();
    await screen(page).getByText("agent ready").waitFor();

    harness.setReachable(false);
    await page.getByText("Reconnecting…").waitFor();
    harness.setReachable(true);
    await page.getByText("Reconnecting…").waitFor({ state: "detached", timeout: 15000 });

    tmux("send-keys", "-t", SESSION, "-l", "typed after the drop");
    await screen(page).getByText("typed after the drop").waitFor();
    await until(() => clients().length === 1, "the lost terminal to be detached");
    await page.close();
  });

  test("re-attaches on returning to the page, leaving one tmux client that still takes input", async () => {
    const page = await openTerminal();
    await screen(page).getByText("agent ready").waitFor();
    const requestsBefore = attachRequests;
    await page.evaluate(() => document.dispatchEvent(new Event("visibilitychange")));
    await until(() => attachRequests === requestsBefore + 1 && clients().length === 1, "the terminal to be re-attached");

    await screen(page).getByText("agent ready").waitFor();
    await page.keyboard.type("typed after returning");
    await screen(page).getByText("typed after returning").waitFor();
    await page.close();
  });

  test("says why the terminal is unavailable and picks the session up once it is back", async () => {
    const page = await openTerminal();
    await screen(page).getByText("agent ready").waitFor();

    tmux("kill-server");
    await page.getByText("The agent's terminal session is not running").waitFor();
    startSession("agent restarted");
    await screen(page).getByText("agent restarted").waitFor();
    assert.equal(await page.getByRole("status").count(), 0);
    await page.close();
  });

  test("makes no request the harness does not know", () => {
    assert.deepEqual(harness.unstubbedRequests, []);
  });
});
