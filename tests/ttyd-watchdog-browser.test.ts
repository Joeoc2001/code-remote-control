import { after, before, beforeEach, describe, test } from "node:test";
import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import { createHash } from "node:crypto";
import { mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { createServer, type Server } from "node:http";
import type { Socket } from "node:net";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { fileURLToPath } from "node:url";
import { chromium, type Browser, type Page } from "playwright";

const repoRoot = fileURLToPath(new URL("..", import.meta.url));

const FAKE_TTYD_CLIENT = `
<script>
(function () {
  var path = window.location.pathname.replace(/[/]+$/, "");
  var wsUrl = (location.protocol === "https:" ? "wss:" : "ws:") + "//" + location.host + path + "/ws";
  var tokenUrl = location.protocol + "//" + location.host + path + "/token";
  var doReconnect = true;
  var socket = null;
  function onWindowUnload(event) {
    event.preventDefault();
    if (socket && socket.readyState === WebSocket.OPEN) {
      var message = "Close terminal? this will also terminate the command.";
      event.returnValue = message;
      return message;
    }
    return undefined;
  }
  window.addEventListener("beforeunload", onWindowUnload);
  function status(text) { document.getElementById("status").textContent = text; }
  function refreshToken() { return fetch(tokenUrl).then(function () {}, function () {}); }
  function connect() {
    socket = new WebSocket(wsUrl, ["tty"]);
    socket.onmessage = function (event) {
      if (JSON.parse(event.data).disableLeaveAlert) window.removeEventListener("beforeunload", onWindowUnload);
    };
    socket.onopen = function () { doReconnect = true; status("connected"); };
    socket.onerror = function () { doReconnect = false; };
    socket.onclose = function (event) {
      if (event.code !== 1000 && doReconnect) {
        status("Reconnecting...");
        refreshToken().then(connect);
      } else {
        status("Press Enter to Reconnect");
      }
    };
  }
  window.addEventListener("load", function () { refreshToken().then(connect); });
})();
</script>
`;

type UpgradeMode = "accept" | "refuse" | "hang";
type TokenMode = "ok" | "unavailable" | "html";

interface FakeTtyd {
  origin: string;
  loads: number;
  tokenRequests: number;
  handshakes: number;
  upgradeMode: UpgradeMode;
  hangNextUpgrades: number;
  hangNextLoads: number;
  tokenMode: TokenMode;
  disableLeaveAlert: boolean;
  openSockets: Set<Socket>;
  heldSockets: Set<Socket>;
}

function buildIndex(dir: string): string {
  const indexPath = join(dir, "index.html");
  const fontPath = join(dir, "font.woff2");
  const outPath = join(dir, "out.html");
  writeFileSync(indexPath, `<html><head><title>ttyd</title></head><body><div id="status">loading</div>${FAKE_TTYD_CLIENT}</body></html>`);
  writeFileSync(fontPath, Buffer.from([0]));
  execFileSync("node", [
    join(repoRoot, "docker", "build-ttyd-index.mjs"),
    indexPath,
    fontPath,
    join(repoRoot, "docker", "ttyd-watchdog.js"),
    outPath,
    "Test Font",
  ]);
  return readFileSync(outPath, "utf8");
}

function acceptKey(key: string): string {
  return createHash("sha1").update(`${key}258EAFA5-E914-47DA-95CA-C5AB0DC85B11`).digest("base64");
}

function startFakeTtyd(html: string): Promise<{ server: Server; state: FakeTtyd }> {
  const state: FakeTtyd = {
    origin: "",
    loads: 0,
    tokenRequests: 0,
    handshakes: 0,
    upgradeMode: "accept",
    hangNextUpgrades: 0,
    hangNextLoads: 0,
    tokenMode: "ok",
    disableLeaveAlert: true,
    openSockets: new Set(),
    heldSockets: new Set(),
  };

  const server = createServer((req, res) => {
    const path = new URL(req.url ?? "/", "http://localhost").pathname;
    if (path === "/token") {
      state.tokenRequests += 1;
      if (state.tokenMode === "ok") res.writeHead(200, { "Content-Type": "application/json" }).end('{"token":""}');
      else if (state.tokenMode === "html") res.writeHead(200, { "Content-Type": "text/html; charset=utf-8" }).end("<!doctype html><title>CRC</title>");
      else res.writeHead(503).end();
      return;
    }
    if (path === "/") {
      state.loads += 1;
      if (state.hangNextLoads > 0) {
        state.hangNextLoads -= 1;
        return;
      }
      res.writeHead(200, { "Content-Type": "text/html; charset=utf-8" }).end(html);
      return;
    }
    res.writeHead(404).end();
  });

  server.on("upgrade", (req, socket: Socket) => {
    socket.on("error", () => {});
    if (state.hangNextUpgrades > 0) {
      state.hangNextUpgrades -= 1;
      state.heldSockets.add(socket);
      return;
    }
    if (state.upgradeMode === "refuse") {
      socket.destroy();
      return;
    }
    if (state.upgradeMode === "hang") {
      state.heldSockets.add(socket);
      return;
    }
    const key = req.headers["sec-websocket-key"];
    if (typeof key !== "string") throw new Error("upgrade without a Sec-WebSocket-Key");
    socket.write(
      "HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\n" +
        `Sec-WebSocket-Accept: ${acceptKey(key)}\r\nSec-WebSocket-Protocol: tty\r\n\r\n`,
    );
    state.handshakes += 1;
    const preferences = Buffer.from(JSON.stringify({ disableLeaveAlert: state.disableLeaveAlert }));
    socket.write(Buffer.concat([Buffer.from([0x81, preferences.length]), preferences]));
    state.openSockets.add(socket);
    socket.resume();
    socket.on("end", () => socket.end());
    socket.on("close", () => state.openSockets.delete(socket));
  });

  return new Promise((resolve) => {
    server.listen(0, "127.0.0.1", () => {
      const address = server.address();
      if (address === null || typeof address === "string") throw new Error("fake ttyd has no port");
      state.origin = `http://127.0.0.1:${address.port}`;
      resolve({ server, state });
    });
  });
}

async function waitFor(condition: () => boolean, timeoutMs: number, what: string): Promise<void> {
  const deadline = Date.now() + timeoutMs;
  while (!condition()) {
    assert.ok(Date.now() < deadline, `timed out after ${timeoutMs}ms waiting for ${what}`);
    await new Promise((resolve) => setTimeout(resolve, 50));
  }
}

function killOpenSockets(ttyd: FakeTtyd): void {
  for (const socket of ttyd.openSockets) socket.destroy();
}

async function setHidden(page: Page, hidden: boolean): Promise<void> {
  await page.evaluate(
    `Object.defineProperty(document, "hidden", { configurable: true, value: ${hidden} });` +
      `document.dispatchEvent(new Event("visibilitychange"));`,
  );
}

describe("ttyd reconnect watchdog in a browser", () => {
  let dir: string;
  let server: Server;
  let ttyd: FakeTtyd;
  let browser: Browser;
  let page: Page;

  before(async () => {
    dir = mkdtempSync(join(tmpdir(), "crc-ttyd-watchdog-"));
    ({ server, state: ttyd } = await startFakeTtyd(buildIndex(dir)));
    browser = await chromium.launch();
  });

  after(async () => {
    await browser.close();
    for (const socket of [...ttyd.openSockets, ...ttyd.heldSockets]) socket.destroy();
    server.closeAllConnections();
    await new Promise<void>((resolve) => server.close(() => resolve()));
    rmSync(dir, { recursive: true, force: true });
  });

  beforeEach(async () => {
    await page?.close();
    for (const socket of [...ttyd.openSockets, ...ttyd.heldSockets]) socket.destroy();
    Object.assign(ttyd, { loads: 0, tokenRequests: 0, handshakes: 0, upgradeMode: "accept", hangNextUpgrades: 0, hangNextLoads: 0, tokenMode: "ok", disableLeaveAlert: true });
    page = await browser.newPage();
  });

  async function openTerminal(): Promise<void> {
    await page.goto(ttyd.origin);
    await waitFor(() => ttyd.openSockets.size === 1, 5000, "the first terminal socket");
    await page.getByText("connected").waitFor();
  }

  test("reloads into a live terminal once the server is back after ttyd's single reconnect fails", async () => {
    await openTerminal();

    ttyd.upgradeMode = "refuse";
    ttyd.tokenMode = "unavailable";
    killOpenSockets(ttyd);

    await page.getByText("Press Enter to Reconnect").waitFor({ timeout: 5000 });
    await page.getByText("Reconnecting (attempt 2)...").waitFor({ timeout: 10000 });
    assert.equal(ttyd.loads, 1, "reloaded while the server was unreachable");

    ttyd.upgradeMode = "accept";
    ttyd.tokenMode = "ok";
    await waitFor(() => ttyd.loads === 2 && ttyd.openSockets.size === 1, 15000, "a reload into an open socket");
    await page.getByText("connected").waitFor();
    assert.equal(await page.locator("#crc-reconnect-status").count(), 0);
  });

  test("reloads a terminal whose WebSocket handshake hangs", async () => {
    ttyd.hangNextUpgrades = 1;
    await page.goto(ttyd.origin);
    await page.waitForTimeout(8000);
    assert.equal(ttyd.loads, 1);
    assert.equal(ttyd.handshakes, 0);

    await waitFor(() => ttyd.loads === 2 && ttyd.openSockets.size === 1, 10000, "a reload after the stalled handshake");
    await page.getByText("connected").waitFor();
  });

  test("tries again when the reload itself hangs", async () => {
    await openTerminal();
    ttyd.hangNextLoads = 1;
    ttyd.upgradeMode = "refuse";
    killOpenSockets(ttyd);

    await waitFor(() => ttyd.loads === 2, 10000, "the reload that hangs");
    ttyd.upgradeMode = "accept";
    await waitFor(() => ttyd.loads === 3 && ttyd.openSockets.size === 1, 20000, "a second reload into an open socket");
    await page.getByText("connected").waitFor();
    assert.equal(await page.locator("#crc-reconnect-status").count(), 0);
  });

  test("reloads an apparently open terminal after the network went away and came back", async () => {
    await openTerminal();

    await page.context().setOffline(true);
    await page.waitForTimeout(3000);
    assert.equal(ttyd.tokenRequests, 1, "probed while offline");
    assert.equal(ttyd.openSockets.size, 1, "the socket did not outlive the offline period");
    assert.equal(await page.locator("#crc-reconnect-status").count(), 0);
    await page.context().setOffline(false);

    await waitFor(() => ttyd.loads === 2 && ttyd.openSockets.size === 1, 5000, "a reload after the network returned");
  });

  test("reloads after a short hide during which the network went away and came back", async () => {
    await openTerminal();
    await setHidden(page, true);
    await page.context().setOffline(true);
    await page.context().setOffline(false);
    await page.waitForTimeout(3000);
    assert.equal(ttyd.loads, 1, "reloaded while hidden");

    await setHidden(page, false);
    await waitFor(() => ttyd.loads === 2 && ttyd.openSockets.size === 1, 5000, "a reload on return");
  });

  test("keeps an open terminal after a short hide with no network change", async () => {
    await openTerminal();
    await setHidden(page, true);
    await page.waitForTimeout(3000);
    await setHidden(page, false);
    await page.waitForTimeout(3000);
    assert.equal(ttyd.loads, 1);
    assert.equal(ttyd.handshakes, 1);
  });

  test("reloads a visible terminal whose timers were suspended", async () => {
    await openTerminal();
    await page.evaluate("{ const now = Date.now; Date.now = () => now() + 31000; }");
    await waitFor(() => ttyd.loads === 2 && ttyd.openSockets.size === 1, 5000, "a reload after the suspension");
  });

  test("leaves a terminal alone after a normal closure", async () => {
    await openTerminal();

    for (const socket of ttyd.openSockets) socket.end(Buffer.from([0x88, 0x02, 0x03, 0xe8]));
    await page.getByText("Press Enter to Reconnect").waitFor({ timeout: 5000 });
    await page.waitForTimeout(5000);

    assert.equal(ttyd.loads, 1);
    assert.equal(await page.locator("#crc-reconnect-status").count(), 0);
  });

  test("reloads a terminal restored from the back-forward cache", async () => {
    await openTerminal();

    await page.evaluate(() => {
      const event = new Event("pageshow");
      Object.defineProperty(event, "persisted", { value: true });
      window.dispatchEvent(event);
    });

    await waitFor(() => ttyd.loads === 2 && ttyd.openSockets.size === 1, 5000, "a reload after a bfcache restore");
  });

  test("does not reload when /token answers with a page that is not ttyd's", async () => {
    await openTerminal();

    ttyd.upgradeMode = "refuse";
    ttyd.tokenMode = "html";
    killOpenSockets(ttyd);

    await page.getByText("Reconnecting (attempt 3)...").waitFor({ timeout: 10000 });
    assert.ok(ttyd.tokenRequests > 1, "never probed /token");
    assert.equal(ttyd.loads, 1, "reloaded on a /token answer that was not ttyd's");

    ttyd.upgradeMode = "accept";
    ttyd.tokenMode = "ok";
    await waitFor(() => ttyd.loads === 2 && ttyd.openSockets.size === 1, 15000, "a reload once ttyd answers /token");
  });

  test("reloads a live terminal the user has typed into without a leave prompt", async () => {
    const dialogs: string[] = [];
    page.on("dialog", (dialog) => dialogs.push(dialog.type()));
    await openTerminal();
    await page.locator("#status").click();
    await page.keyboard.type("ls");

    await page.evaluate(() => {
      const event = new Event("pageshow");
      Object.defineProperty(event, "persisted", { value: true });
      window.dispatchEvent(event);
    });

    await waitFor(() => ttyd.loads === 2 && ttyd.openSockets.size === 1, 5000, "a reload of the live terminal");
    assert.deepEqual(dialogs, []);
  });

  test("the fake ttyd client blocks that reload when the leave alert is left on", async () => {
    ttyd.disableLeaveAlert = false;
    const dialogs: string[] = [];
    page.on("dialog", (dialog) => dialogs.push(dialog.type()));
    await openTerminal();
    await page.locator("#status").click();
    await page.keyboard.type("ls");

    await page.evaluate(() => {
      const event = new Event("pageshow");
      Object.defineProperty(event, "persisted", { value: true });
      window.dispatchEvent(event);
    });

    await waitFor(() => dialogs.length === 1, 5000, "the leave prompt");
    await page.waitForTimeout(2000);
    assert.deepEqual(dialogs, ["beforeunload"]);
    assert.equal(ttyd.loads, 1);
  });

  test("waits while hidden and recovers as soon as the page is visible again", async () => {
    await openTerminal();
    await setHidden(page, true);

    ttyd.upgradeMode = "refuse";
    killOpenSockets(ttyd);
    await page.getByText("Press Enter to Reconnect").waitFor({ timeout: 5000 });
    const tokenRequestsWhileHidden = ttyd.tokenRequests;
    await page.waitForTimeout(6000);

    assert.equal(ttyd.tokenRequests, tokenRequestsWhileHidden, "probed while hidden");
    assert.equal(ttyd.loads, 1);

    ttyd.upgradeMode = "accept";
    await setHidden(page, false);
    await waitFor(() => ttyd.loads === 2 && ttyd.openSockets.size === 1, 5000, "a reload once visible");
  });

  test("reports the socket's life and the recovery to an embedding page", async () => {
    type Report = { event: string; detail: Record<string, unknown> };
    await page.goto(`${ttyd.origin}/token`);
    await page.evaluate(
      `window.reports = [];` +
        `window.addEventListener("message", (event) => window.reports.push(event.data));` +
        `document.body.innerHTML = '<iframe src="/"></iframe>';`,
    );
    await waitFor(() => ttyd.openSockets.size === 1, 5000, "the framed terminal socket");
    const reports = () => page.evaluate<Report[]>("window.reports");

    ttyd.upgradeMode = "refuse";
    ttyd.tokenMode = "unavailable";
    killOpenSockets(ttyd);
    await page.frameLocator("iframe").getByText("Reconnecting (attempt 2)...").waitFor({ timeout: 10000 });
    ttyd.upgradeMode = "accept";
    ttyd.tokenMode = "ok";
    await waitFor(() => ttyd.loads === 2 && ttyd.openSockets.size === 1, 15000, "a reload into an open socket");
    await page.waitForFunction('window.reports.filter((r) => r.event === "socket-open").length === 2');

    const seen = await reports();
    assert.ok(seen.every((report) => (report as unknown as { type: string }).type === "crc-terminal-telemetry"));
    const events = seen.map((report) => report.event);
    for (const event of ["socket-open", "socket-close", "socket-error", "recover", "probe", "reload"]) {
      assert.ok(events.includes(event), `missing ${event} in ${events.join()}`);
    }
    assert.equal(seen.find((report) => report.event === "socket-close")?.detail.code, 1006);
    assert.deepEqual([...new Set(seen.filter((r) => r.event === "probe").map((r) => r.detail.reachable))], [false, true]);
    assert.ok(seen.every((r) => Object.values(r.detail).every((v) => v === null || typeof v !== "object")));
  });
});
