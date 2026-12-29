import { test, describe } from "node:test";
import assert from "node:assert/strict";
import { mkdtempSync, readFileSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import path from "node:path";
import { INSTANCE_STATES, writeInstanceStatus } from "./helpers/crc-agent.js";

const settings = JSON.parse(readFileSync(path.join(__dirname, "..", "fixtures", "claude-settings.template.json"), "utf-8"));
const hooks: Record<string, Array<{ matcher?: string; hooks: Array<{ command: string; timeout?: number }> }>> = settings.hooks;

function statesWrittenBy(event: string, matcher?: string): string[] {
  return (hooks[event] ?? [])
    .filter((entry) => entry.matcher === matcher)
    .flatMap((entry) => entry.hooks.map((hook) => hook.command))
    .flatMap((command) => {
      const match = command.match(/^\/usr\/local\/bin\/crc-agent hook instance-status (\S+)$/);
      return match ? [match[1]] : [];
    });
}

describe("instance status hook wiring", () => {
  test("every instance-status hook names a state the hook script accepts", () => {
    const commands = Object.values(hooks)
      .flat()
      .flatMap((entry) => entry.hooks.map((hook) => hook.command))
      .filter((command) => command.includes("instance-status"));

    assert.ok(commands.length > 0);
    const dir = mkdtempSync(path.join(tmpdir(), "crc-hook-wiring-"));
    try {
      for (const command of commands) {
        const state = command.split(" ").pop()!;
        assert.ok(INSTANCE_STATES.includes(state), `${command} does not name a valid instance state`);
        writeInstanceStatus(path.join(dir, "status.json"), state);
      }
    } finally {
      rmSync(dir, { recursive: true, force: true });
    }
  });

  test("a submitted prompt marks the agent as working", () => {
    assert.deepEqual(statesWrittenBy("UserPromptSubmit"), ["working"]);
  });

  test("asking the user a question marks the agent as waiting", () => {
    assert.deepEqual(statesWrittenBy("PreToolUse", "AskUserQuestion"), ["waiting"]);
  });

  test("a permission prompt marks the agent as waiting", () => {
    assert.deepEqual(statesWrittenBy("Notification", "permission_prompt"), ["waiting"]);
  });

  test("any finished tool call clears the wait, so an answered question resumes as working", () => {
    assert.deepEqual(statesWrittenBy("PostToolUse"), ["working"]);
  });

  test("the end of a session marks the agent as finished", () => {
    assert.deepEqual(statesWrittenBy("SessionEnd"), ["finished"]);
  });

  test("the end of a turn is left to the git hygiene hook", () => {
    assert.deepEqual(statesWrittenBy("Stop"), []);
    assert.equal(hooks.Stop.length, 1);
    assert.match(hooks.Stop[0].hooks[0].command, /^\/usr\/local\/bin\/crc-agent hook git-hygiene$/);
  });

  test("no hook maps the post-turn idle notification onto a state, which would clobber finished", () => {
    for (const entry of hooks.Notification ?? []) {
      assert.notEqual(entry.matcher, "idle_prompt");
    }
    assert.ok(!JSON.stringify(hooks).includes("idle_prompt"));
  });
});
