import { afterEach, beforeEach, describe, it } from "node:test";
import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import { mkdtempSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { PassThrough } from "node:stream";
import { setImmediate as tick } from "node:timers/promises";
import type Dockerode from "dockerode";
import { attachTmux, execInContainer, type TerminalAttachment } from "./container-exec.js";
import { startFakeDockerDaemon, type FakeDockerDaemon } from "./testing/fake-docker-daemon.js";

const SESSION = "crc-exec-test";

let tmuxDirectory: string;
let env: NodeJS.ProcessEnv;
let daemon: FakeDockerDaemon;

function tmux(...args: string[]): string {
  return execFileSync("tmux", args, { env, encoding: "utf-8", stdio: ["ignore", "pipe", "pipe"] }).trim();
}

const clientCount = () => tmux("list-clients", "-t", SESSION).split("\n").filter(Boolean).length;
const clientSizes = () => tmux("list-clients", "-t", SESSION, "-F", "#{client_width}x#{client_height}");

async function until(condition: () => boolean, what: string): Promise<void> {
  const deadline = Date.now() + 5000;
  while (!condition()) {
    assert.ok(Date.now() < deadline, `timed out waiting for ${what}`);
    await new Promise((resolve) => setTimeout(resolve, 20));
  }
}

function attach(session = SESSION): Promise<TerminalAttachment> {
  return attachTmux(daemon.docker.getContainer("container"), session, { cols: 90, rows: 30 });
}

function collect(terminal: TerminalAttachment): () => string {
  const chunks: Buffer[] = [];
  terminal.stream.on("data", (chunk: Buffer) => chunks.push(chunk));
  return () => Buffer.concat(chunks).toString();
}

beforeEach(async () => {
  tmuxDirectory = mkdtempSync(join(tmpdir(), "crc-tmux-"));
  env = { PATH: process.env.PATH, HOME: tmuxDirectory, TMUX_TMPDIR: tmuxDirectory, LC_ALL: "C.UTF-8" };
  tmux("-f", "/dev/null", "new-session", "-d", "-s", SESSION, "sh", "-c", "printf 'ready ✻\\n'; exec cat");
  daemon = await startFakeDockerDaemon({ PATH: env.PATH, HOME: env.HOME, TMUX_TMPDIR: env.TMUX_TMPDIR });
});

afterEach(async () => {
  tmux("kill-server");
  await daemon.stop();
  rmSync(tmuxDirectory, { recursive: true, force: true });
});

describe("attachTmux", () => {
  it("shows the session, types into it and resizes it", async () => {
    const terminal = await attach();
    const output = collect(terminal);
    await until(() => output().includes("ready ✻"), "the session to be drawn");
    await until(() => clientSizes() === "90x30", "the initial size");

    terminal.stream.write("héllo\r");
    await until(() => tmux("capture-pane", "-p", "-t", SESSION).split("héllo").length === 3, "the typed line and its echo");

    await terminal.resize({ cols: 120, rows: 40 });
    await until(() => clientSizes() === "120x40", "the new size");
    await terminal.dispose();
  });

  it("applies a resize only after the previous one has finished, even if that one failed", async () => {
    const sent: number[] = [];
    let failFirst = (_err: Error): void => {};
    const exec = {
      start: async () => new PassThrough(),
      resize: ({ w }: { w: number }) => {
        sent.push(w);
        return sent.length === 1 ? new Promise((_resolve, reject) => (failFirst = reject)) : Promise.resolve();
      },
    };
    const terminal = await attachTmux({ exec: async () => exec } as unknown as Dockerode.Container, SESSION, { cols: 90, rows: 30 });
    const resized = terminal.resize({ cols: 120, rows: 40 });
    await tick();
    assert.deepEqual(sent, [90]);

    failFirst(new Error("the first resize fails"));
    await resized;
    assert.deepEqual(sent, [90, 120]);
  });

  it("ends only its own tmux client when disposed", async () => {
    const [kept, dropped] = [await attach(), await attach()];
    collect(kept);
    collect(dropped);
    await until(() => clientCount() === 2, "both clients");

    await dropped.dispose();
    assert.equal(clientCount(), 1);
    assert.equal(kept.stream.destroyed, false);

    await kept.dispose();
    assert.equal(clientCount(), 0);
    assert.equal(tmux("has-session", "-t", SESSION), "");
  });

  it("leaves no tmux client behind when disposed before the client has started", async () => {
    const terminal = await attach();
    await terminal.dispose();
    assert.equal(clientCount(), 0);
    assert.notEqual(daemon.execs[0].exitCode, null);
  });

  it("explains that the session is not running", async () => {
    const terminal = await attach("missing");
    const output = collect(terminal);
    await new Promise((resolve) => terminal.stream.on("close", resolve));
    assert.match(output(), /can't find session/);
    assert.match(await terminal.exitReason(), /session is not running \(tmux exited with status 1\)/);
    await terminal.dispose();
  });
});

describe("execInContainer", () => {
  it("fails with the command's output when it exits unsuccessfully", async () => {
    const container = daemon.docker.getContainer("container");
    await execInContainer(container, ["true"]);
    await assert.rejects(execInContainer(container, ["sh", "-c", "echo broken >&2; exit 3"]), /exited with status 3 .*: broken/);
  });
});
