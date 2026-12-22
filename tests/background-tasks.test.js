const { test, describe, beforeEach, afterEach } = require("node:test");
const assert = require("node:assert/strict");
const { spawn } = require("node:child_process");
const { closeSync, mkdtempSync, openSync, rmSync, writeFileSync } = require("node:fs");
const os = require("node:os");
const path = require("node:path");
const { setTimeout: delay } = require("node:timers/promises");
const {
  isHeldOpenByAnyProcess,
  pendingBackgroundTasks,
  readPendingBackgroundTasks,
  readSessionStartedAt,
  sessionStartedAtPath,
} = require("../agent-hooks/hooks/background-tasks.js");

function transcript(...entries) {
  return `${entries.map((entry) => JSON.stringify(entry)).join("\n")}\n`;
}

function pendingBackgroundTaskIds(text, options) {
  return pendingBackgroundTasks(text, options).map((task) => task.id);
}

function readPendingBackgroundTaskIds(transcriptPath) {
  return readPendingBackgroundTasks(transcriptPath).map((task) => task.id);
}

function toolUse(toolUseId, name, input) {
  return {
    type: "assistant",
    message: {
      model: "claude-opus-5-5",
      type: "message",
      role: "assistant",
      content: [{ type: "tool_use", id: toolUseId, name, input, caller: { type: "direct" } }],
    },
    wireToolInputs: { [toolUseId]: input },
    uuid: `assistant-${toolUseId}`,
  };
}

function backgroundBashLaunch(taskId, { outputFile = null, timestamp } = {}) {
  const outputNote = outputFile
    ? ` Output is being written to: ${outputFile}. You will be notified when it completes. To check interim output, use Read on that file path.`
    : "";
  return {
    type: "user",
    ...(timestamp ? { timestamp } : {}),
    message: {
      role: "user",
      content: [
        {
          tool_use_id: `toolu_${taskId}`,
          type: "tool_result",
          content: `Command running in background with ID: ${taskId}.${outputNote}`,
          is_error: false,
        },
      ],
    },
    toolUseResult: { stdout: "", stderr: "", interrupted: false, isImage: false, backgroundTaskId: taskId },
  };
}

function taskStop(input, timestamp) {
  return {
    type: "assistant",
    ...(timestamp ? { timestamp } : {}),
    message: { role: "assistant", content: [{ type: "tool_use", id: "toolu_stop", name: "TaskStop", input }] },
  };
}

function holdOpen(file) {
  const fd = openSync(file, "a");
  const child = spawn("sleep", ["60"], { stdio: ["ignore", fd, fd] });
  closeSync(fd);
  return child;
}

async function release(child) {
  if (child.exitCode !== null || child.signalCode !== null) return;
  const exited = new Promise((resolve) => child.once("exit", resolve));
  child.kill("SIGKILL");
  await exited;
}

async function waitFor(condition) {
  const deadline = Date.now() + 5_000;
  while (!condition() && Date.now() < deadline) await delay(20);
  assert.ok(condition(), "timed out waiting for the condition");
}

function foregroundBashResult() {
  return {
    type: "user",
    message: { role: "user", content: [{ tool_use_id: "toolu_fg", type: "tool_result", content: "ok" }] },
    toolUseResult: { stdout: "ok", stderr: "", interrupted: false, isImage: false },
  };
}

function agentLaunch(agentId) {
  return {
    type: "user",
    message: { role: "user", content: [{ tool_use_id: `toolu_${agentId}`, type: "tool_result", content: "launched" }] },
    toolUseResult: {
      status: "async_launched",
      isAsync: true,
      agentId,
      description: "Investigate auth bug",
      prompt: "Investigate the auth module",
      outputFile: `/tmp/agents/${agentId}.output`,
    },
  };
}

function remoteAgentLaunch(taskId) {
  return {
    type: "user",
    message: { role: "user", content: [{ tool_use_id: `toolu_${taskId}`, type: "tool_result", content: "launched" }] },
    toolUseResult: {
      status: "remote_launched",
      taskId,
      sessionUrl: "https://claude.ai/code/session",
      description: "Remote work",
    },
  };
}

function monitorLaunch(taskId, { timeoutMs = 60000, persistent = false, timestamp } = {}) {
  return {
    type: "user",
    ...(timestamp ? { timestamp } : {}),
    message: {
      role: "user",
      content: [
        {
          tool_use_id: `toolu_${taskId}`,
          type: "tool_result",
          content: `Monitor started (task ${taskId}, expires in 1m unless the source ends first; events arrive as notifications)`,
        },
      ],
    },
    toolUseResult: { taskId, timeoutMs, persistent },
  };
}

function monitorEventText(taskId, event) {
  return [
    "<task-notification>",
    `<task-id>${taskId}</task-id>`,
    `<summary>Monitor event: "Watch the build log"</summary>`,
    `<event>${event}</event>`,
    "</task-notification>",
  ].join("\n");
}

function monitorEvent(taskId, event = "first") {
  return { type: "queue-operation", operation: "enqueue", timestamp: "2026-08-30T04:51:51.359Z", content: monitorEventText(taskId, event) };
}

function deliveredMonitorEvent(taskId, event = "first") {
  return {
    type: "attachment",
    attachment: { type: "queued_command", prompt: monitorEventText(taskId, event), commandMode: "task-notification" },
  };
}

function notificationText(taskId, status = "completed") {
  return [
    "<task-notification>",
    `<task-id>${taskId}</task-id>`,
    `<status>${status}</status>`,
    `<summary>Background command completed</summary>`,
    "</task-notification>",
  ].join("\n");
}

function queuedNotification(taskId, status = "completed") {
  return {
    type: "queue-operation",
    operation: "enqueue",
    timestamp: "2026-08-30T04:51:51.359Z",
    content: notificationText(taskId, status),
  };
}

function deliveredNotification(taskId, status = "completed") {
  return {
    type: "attachment",
    attachment: {
      type: "queued_command",
      prompt: notificationText(taskId, status),
      commandMode: "task-notification",
      timestamp: "2026-08-30T04:51:51.359Z",
    },
  };
}

function notificationAsUserText(taskId, status = "completed") {
  return {
    type: "user",
    message: {
      role: "user",
      content: [{ type: "text", text: `<system-reminder>\n${notificationText(taskId, status)}\n</system-reminder>` }],
    },
  };
}

function toolResultQuoting(text) {
  return {
    type: "user",
    message: { role: "user", content: [{ tool_use_id: "toolu_read", type: "tool_result", content: text }] },
    toolUseResult: { stdout: text, stderr: "", interrupted: false, isImage: false },
  };
}

describe("pendingBackgroundTaskIds", () => {
  test("reports nothing for a transcript without background work", () => {
    assert.deepEqual(pendingBackgroundTaskIds(transcript(foregroundBashResult())), []);
  });

  test("reports a background bash command that has not notified yet", () => {
    assert.deepEqual(pendingBackgroundTaskIds(transcript(backgroundBashLaunch("bq17zaptz"))), ["bq17zaptz"]);
  });

  test("clears a background bash command once its queued notification lands", () => {
    const text = transcript(backgroundBashLaunch("bq17zaptz"), queuedNotification("bq17zaptz"));

    assert.deepEqual(pendingBackgroundTaskIds(text), []);
  });

  test("clears a background task from the notification delivered to the agent", () => {
    const text = transcript(backgroundBashLaunch("bq17zaptz"), deliveredNotification("bq17zaptz"));

    assert.deepEqual(pendingBackgroundTaskIds(text), []);
  });

  test("clears a background task from a notification delivered as user message text", () => {
    const text = transcript(backgroundBashLaunch("bq17zaptz"), notificationAsUserText("bq17zaptz"));

    assert.deepEqual(pendingBackgroundTaskIds(text), []);
  });

  test("reports a background subagent that has not notified yet", () => {
    assert.deepEqual(pendingBackgroundTaskIds(transcript(agentLaunch("agent-a1b"))), ["agent-a1b"]);
  });

  test("clears a background subagent on any terminal notification status", () => {
    for (const status of ["completed", "failed", "killed", "blocked"]) {
      const text = transcript(agentLaunch("agent-a1b"), queuedNotification("agent-a1b", status));

      assert.deepEqual(pendingBackgroundTaskIds(text), [], `status ${status} should clear the task`);
    }
  });

  test("reports a remotely launched agent that has not notified yet", () => {
    assert.deepEqual(pendingBackgroundTaskIds(transcript(remoteAgentLaunch("remote-7"))), ["remote-7"]);
  });

  test("tracks several background tasks independently", () => {
    const text = transcript(
      backgroundBashLaunch("bq17zaptz"),
      agentLaunch("agent-a1b"),
      agentLaunch("agent-c3d"),
      queuedNotification("agent-a1b"),
    );

    assert.deepEqual(pendingBackgroundTaskIds(text).sort(), ["agent-c3d", "bq17zaptz"]);
  });

  test("reports a task relaunched under the same id after its earlier notification", () => {
    const text = transcript(
      agentLaunch("agent-a1b"),
      queuedNotification("agent-a1b"),
      agentLaunch("agent-a1b"),
    );

    assert.deepEqual(pendingBackgroundTaskIds(text), ["agent-a1b"]);
  });

  test("ignores a notification for a task that was never launched", () => {
    assert.deepEqual(pendingBackgroundTaskIds(transcript(queuedNotification("agent-zzz"))), []);
  });

  test("skips blank and half-written lines instead of failing", () => {
    const text = `${JSON.stringify(backgroundBashLaunch("bq17zaptz"))}\n\n{"type":"user","message":{"rol`;

    assert.deepEqual(pendingBackgroundTaskIds(text), ["bq17zaptz"]);
  });

  test("is not fooled by a tool result quoting notification XML for a pending task", () => {
    const text = transcript(agentLaunch("agent-a1b"), toolResultQuoting(notificationText("agent-a1b")));

    assert.deepEqual(pendingBackgroundTaskIds(text), ["agent-a1b"]);
  });

  test("is not fooled by the agent writing notification XML into a file", () => {
    const write = {
      type: "assistant",
      message: {
        role: "assistant",
        content: [
          {
            type: "tool_use",
            id: "toolu_write",
            name: "Write",
            input: { file_path: "/workspace/fixture.md", content: notificationText("agent-a1b") },
          },
        ],
      },
    };
    const text = transcript(agentLaunch("agent-a1b"), write);

    assert.deepEqual(pendingBackgroundTaskIds(text), ["agent-a1b"]);
  });

  test("is not fooled by transcript prose that merely mentions a task id", () => {
    const prose = {
      type: "assistant",
      message: { role: "assistant", content: [{ type: "text", text: "Task bq17zaptz completed, I think." }] },
    };

    assert.deepEqual(pendingBackgroundTaskIds(transcript(backgroundBashLaunch("bq17zaptz"), prose)), ["bq17zaptz"]);
  });

  test("records the output file named in a background bash launch", () => {
    const text = transcript(backgroundBashLaunch("bq17zaptz", { outputFile: "/tmp/claude-0/-workspace/s1/tasks/bq17zaptz.output" }));

    assert.deepEqual(pendingBackgroundTasks(text).map((task) => task.outputFile), [
      "/tmp/claude-0/-workspace/s1/tasks/bq17zaptz.output",
    ]);
  });

  test("records no output file for launches that do not name one", () => {
    const text = transcript(backgroundBashLaunch("bq17zaptz"), agentLaunch("agent-a1b"), remoteAgentLaunch("remote-7"));

    assert.deepEqual(pendingBackgroundTasks(text).map((task) => task.outputFile), [null, null, null]);
  });

  test("treats a TaskStop call as terminal for a bash task that never notifies", () => {
    const text = transcript(backgroundBashLaunch("bq17zaptz"), taskStop({ task_id: "bq17zaptz" }));

    assert.deepEqual(pendingBackgroundTaskIds(text), []);
  });

  test("accepts the deprecated shell_id spelling of a TaskStop call", () => {
    const text = transcript(backgroundBashLaunch("bq17zaptz"), taskStop({ shell_id: "bq17zaptz" }));

    assert.deepEqual(pendingBackgroundTaskIds(text), []);
  });

  test("only clears the task the TaskStop call names", () => {
    const text = transcript(backgroundBashLaunch("bq17zaptz"), agentLaunch("agent-a1b"), taskStop({ task_id: "agent-a1b" }));

    assert.deepEqual(pendingBackgroundTaskIds(text), ["bq17zaptz"]);
  });

  test("reports a task relaunched under the same id after it was stopped", () => {
    const text = transcript(
      backgroundBashLaunch("bq17zaptz"),
      taskStop({ task_id: "bq17zaptz" }),
      backgroundBashLaunch("bq17zaptz"),
    );

    assert.deepEqual(pendingBackgroundTaskIds(text), ["bq17zaptz"]);
  });

  test("ignores a TaskStop that appears in a tool result rather than a tool call", () => {
    const quoted = toolResultQuoting(JSON.stringify({ name: "TaskStop", input: { task_id: "bq17zaptz" } }));

    assert.deepEqual(pendingBackgroundTaskIds(transcript(backgroundBashLaunch("bq17zaptz"), quoted)), ["bq17zaptz"]);
  });

  test("reports a Monitor that has been started", () => {
    assert.deepEqual(pendingBackgroundTaskIds(transcript(monitorLaunch("bmd7gpnov"))), ["bmd7gpnov"]);
  });

  test("keeps a Monitor pending through the event notifications it streams", () => {
    const text = transcript(
      monitorLaunch("bmd7gpnov"),
      monitorEvent("bmd7gpnov", "first"),
      deliveredMonitorEvent("bmd7gpnov", "first"),
      monitorEvent("bmd7gpnov", "second"),
    );

    assert.deepEqual(pendingBackgroundTaskIds(text), ["bmd7gpnov"]);
  });

  test("keeps a Monitor pending through an event line that contains a status tag", () => {
    const event = "<status>healthy</status>";
    const text = transcript(monitorLaunch("bmd7gpnov"), monitorEvent("bmd7gpnov", event), deliveredMonitorEvent("bmd7gpnov", event));

    assert.deepEqual(pendingBackgroundTaskIds(text), ["bmd7gpnov"]);
  });

  test("clears a Monitor once the notification that its source ended lands", () => {
    for (const ended of [queuedNotification, deliveredNotification, notificationAsUserText]) {
      const text = transcript(monitorLaunch("bmd7gpnov"), monitorEvent("bmd7gpnov"), ended("bmd7gpnov"));

      assert.deepEqual(pendingBackgroundTaskIds(text), [], `${ended.name} should clear the monitor`);
    }
  });

  test("clears a Monitor stopped with TaskStop", () => {
    const text = transcript(monitorLaunch("bmd7gpnov"), monitorEvent("bmd7gpnov"), taskStop({ task_id: "bmd7gpnov" }));

    assert.deepEqual(pendingBackgroundTaskIds(text), []);
  });

  test("does not let a Monitor's events or ending disturb a pending shell, or a shell's ending disturb a Monitor", () => {
    const launches = [monitorLaunch("bmd7gpnov"), backgroundBashLaunch("bq17zaptz")];

    assert.deepEqual(pendingBackgroundTaskIds(transcript(...launches, monitorEvent("bmd7gpnov"))).sort(), ["bmd7gpnov", "bq17zaptz"]);
    assert.deepEqual(pendingBackgroundTaskIds(transcript(...launches, queuedNotification("bmd7gpnov"))), ["bq17zaptz"]);
    assert.deepEqual(pendingBackgroundTaskIds(transcript(...launches, queuedNotification("bq17zaptz"))), ["bmd7gpnov"]);
  });

  test("still clears a shell on a notification that carries no status", () => {
    const text = transcript(backgroundBashLaunch("bq17zaptz"), monitorEvent("bq17zaptz"));

    assert.deepEqual(pendingBackgroundTaskIds(text), []);
  });

  test("drops launches that predate the current session", () => {
    const text = transcript(
      backgroundBashLaunch("old-bash", { timestamp: "2026-09-07T10:00:00.000Z" }),
      { ...agentLaunch("old-agent"), timestamp: "2026-09-07T10:00:01.000Z" },
      backgroundBashLaunch("new-bash", { timestamp: "2026-09-07T10:05:00.500Z" }),
    );

    assert.deepEqual(pendingBackgroundTaskIds(text, { since: "2026-09-07T10:05:00Z" }), ["new-bash"]);
  });

  test("keeps every launch when no session start is known", () => {
    const text = transcript(backgroundBashLaunch("old-bash", { timestamp: "2026-09-07T10:00:00.000Z" }));

    assert.deepEqual(pendingBackgroundTaskIds(text), ["old-bash"]);
    assert.deepEqual(pendingBackgroundTaskIds(text, { since: null }), ["old-bash"]);
  });

  test("keeps launches whose entries carry no timestamp", () => {
    const text = transcript(backgroundBashLaunch("bq17zaptz"));

    assert.deepEqual(pendingBackgroundTaskIds(text, { since: "2026-09-07T10:05:00Z" }), ["bq17zaptz"]);
  });

  test("fails loudly on a session start that is not a timestamp", () => {
    assert.throws(() => pendingBackgroundTasks(transcript(), { since: "yesterday" }), /invalid session start 'yesterday'/);
  });
});

describe("what each pending background task is", () => {
  test("labels a background shell with the description and command of the Bash call that launched it", () => {
    const text = transcript(
      toolUse("toolu_bq17zaptz", "Bash", {
        command: "until gh pr checks 7 | grep -q pass; do sleep 30; done",
        description: "Wait for the PR checks to pass",
        run_in_background: true,
      }),
      backgroundBashLaunch("bq17zaptz", { outputFile: "/tmp/claude-0/-workspace/s1/tasks/bq17zaptz.output" }),
    );

    assert.deepEqual(pendingBackgroundTasks(text), [
      {
        id: "bq17zaptz",
        kind: "shell",
        label: "Wait for the PR checks to pass",
        command: "until gh pr checks 7 | grep -q pass; do sleep 30; done",
        outputFile: "/tmp/claude-0/-workspace/s1/tasks/bq17zaptz.output",
        expiresAt: null,
      },
    ]);
  });

  test("labels a background shell launched without a description by its command", () => {
    const text = transcript(
      toolUse("toolu_bq17zaptz", "Bash", { command: "npm run dev", run_in_background: true }),
      backgroundBashLaunch("bq17zaptz"),
    );

    const [task] = pendingBackgroundTasks(text);
    assert.equal(task.kind, "shell");
    assert.equal(task.label, "npm run dev");
    assert.equal(task.command, "npm run dev");
  });

  test("falls back to the task id when the launching call is not in the transcript", () => {
    const [task] = pendingBackgroundTasks(transcript(backgroundBashLaunch("bq17zaptz")));

    assert.deepEqual({ kind: task.kind, label: task.label, command: task.command }, { kind: "shell", label: "bq17zaptz", command: null });
  });

  test("labels a background agent with the description of the Agent call that launched it", () => {
    const text = transcript(
      toolUse("toolu_agent-a1b", "Agent", { description: "Review the diff", prompt: "...", run_in_background: true }),
      agentLaunch("agent-a1b"),
    );

    assert.deepEqual(pendingBackgroundTasks(text), [
      { id: "agent-a1b", kind: "agent", label: "Review the diff", command: null, outputFile: null, expiresAt: null },
    ]);
  });

  test("falls back to the description in the launch result for an agent", () => {
    const [task] = pendingBackgroundTasks(transcript(agentLaunch("agent-a1b")));

    assert.equal(task.kind, "agent");
    assert.equal(task.label, "Investigate auth bug");
  });

  test("labels a remote agent from its launch result", () => {
    assert.deepEqual(pendingBackgroundTasks(transcript(remoteAgentLaunch("remote-7"))), [
      { id: "remote-7", kind: "remote", label: "Remote work", command: null, outputFile: null, expiresAt: null },
    ]);
  });

  test("labels a Monitor with the description and command of the Monitor call that started it", () => {
    const text = transcript(
      toolUse("toolu_bmd7gpnov", "Monitor", { command: "tail -f build.log", description: "Watch the build log", timeout_ms: 60000 }),
      monitorLaunch("bmd7gpnov", { timestamp: "2026-12-22T10:00:00.000Z" }),
    );

    assert.deepEqual(pendingBackgroundTasks(text), [
      {
        id: "bmd7gpnov",
        kind: "monitor",
        label: "Watch the build log",
        command: "tail -f build.log",
        outputFile: null,
        expiresAt: Date.parse("2026-12-22T10:01:00.000Z"),
      },
    ]);
  });

  test("records no command for a Monitor that watches a websocket", () => {
    const text = transcript(
      toolUse("toolu_bmd7gpnov", "Monitor", { ws: "ws://localhost:8080/events", description: "Watch deploy events" }),
      monitorLaunch("bmd7gpnov"),
    );

    const [task] = pendingBackgroundTasks(text);
    assert.deepEqual({ kind: task.kind, label: task.label, command: task.command }, { kind: "monitor", label: "Watch deploy events", command: null });
  });

  test("gives a persistent Monitor no deadline", () => {
    const [task] = pendingBackgroundTasks(transcript(monitorLaunch("bmd7gpnov", { persistent: true, timestamp: "2026-12-22T10:00:00.000Z" })));

    assert.equal(task.expiresAt, null);
  });

  test("gives a Monitor launch with no timestamp no deadline", () => {
    const [task] = pendingBackgroundTasks(transcript(monitorLaunch("bmd7gpnov")));

    assert.equal(task.expiresAt, null);
  });

  test("fails loudly on a Monitor launch whose timestamp is not a time", () => {
    assert.throws(() => pendingBackgroundTasks(transcript(monitorLaunch("bmd7gpnov", { timestamp: "soon" }))), /invalid monitor launch timestamp 'soon'/);
  });

  test("does not mistake a remote agent launch, which also carries a taskId, for a Monitor", () => {
    const launch = remoteAgentLaunch("remote-7");
    launch.toolUseResult.timeoutMs = 60000;

    assert.deepEqual(pendingBackgroundTasks(transcript(launch)).map((task) => task.kind), ["remote"]);
  });

  test("clears a labelled shell through the queue-operation and queued_command entries of its notification", () => {
    const launch = [
      toolUse("toolu_bq17zaptz", "Bash", { command: "npm test", description: "Run the tests", run_in_background: true }),
      backgroundBashLaunch("bq17zaptz", { outputFile: "/tmp/claude-0/-workspace/s1/tasks/bq17zaptz.output" }),
    ];

    assert.deepEqual(pendingBackgroundTaskIds(transcript(...launch, queuedNotification("bq17zaptz"))), []);
    assert.deepEqual(pendingBackgroundTaskIds(transcript(...launch, deliveredNotification("bq17zaptz"))), []);
  });

  test("keeps shells and agents apart when both are pending", () => {
    const text = transcript(
      toolUse("toolu_bq17zaptz", "Bash", { command: "sleep infinity", description: "Wait forever", run_in_background: true }),
      backgroundBashLaunch("bq17zaptz"),
      toolUse("toolu_agent-a1b", "Agent", { description: "Review the diff", prompt: "..." }),
      agentLaunch("agent-a1b"),
    );

    assert.deepEqual(
      pendingBackgroundTasks(text).map(({ id, kind, label }) => ({ id, kind, label })),
      [
        { id: "bq17zaptz", kind: "shell", label: "Wait forever" },
        { id: "agent-a1b", kind: "agent", label: "Review the diff" },
      ],
    );
  });
});

describe("isHeldOpenByAnyProcess", () => {
  let dir;
  let child = null;

  beforeEach(() => {
    dir = mkdtempSync(path.join(os.tmpdir(), "crc-task-output-"));
  });

  afterEach(async () => {
    if (child) await release(child);
    child = null;
    rmSync(dir, { recursive: true, force: true });
  });

  test("sees a file that a running process writes its output to", async () => {
    const file = path.join(dir, "task.output");
    child = holdOpen(file);

    await waitFor(() => isHeldOpenByAnyProcess(file));
  });

  test("stops seeing the file once that process is gone", async () => {
    const file = path.join(dir, "task.output");
    child = holdOpen(file);
    await waitFor(() => isHeldOpenByAnyProcess(file));

    await release(child);

    assert.equal(isHeldOpenByAnyProcess(file), false);
  });

  test("does not see a file nobody holds open, whether or not it exists", () => {
    const file = path.join(dir, "task.output");
    assert.equal(isHeldOpenByAnyProcess(file), false);

    writeFileSync(file, "done\n");
    assert.equal(isHeldOpenByAnyProcess(file), false);
  });
});

describe("readSessionStartedAt", () => {
  let dir;
  let originalRunDir;

  beforeEach(() => {
    dir = mkdtempSync(path.join(os.tmpdir(), "crc-session-start-"));
    originalRunDir = process.env.CRC_RUN_DIR;
    process.env.CRC_RUN_DIR = dir;
  });

  afterEach(() => {
    if (originalRunDir === undefined) delete process.env.CRC_RUN_DIR;
    else process.env.CRC_RUN_DIR = originalRunDir;
    rmSync(dir, { recursive: true, force: true });
  });

  test("reads the marker the session script writes under the run directory", () => {
    assert.equal(sessionStartedAtPath(), path.join(dir, "crc-session-started-at"));
    writeFileSync(sessionStartedAtPath(), "2026-09-07T10:05:00Z\n");

    assert.equal(readSessionStartedAt(), "2026-09-07T10:05:00Z");
  });

  test("defaults to /run when no run directory is configured", () => {
    delete process.env.CRC_RUN_DIR;

    assert.equal(sessionStartedAtPath(), "/run/crc-session-started-at");
  });

  test("reports no session start when the marker is missing", () => {
    assert.equal(readSessionStartedAt(), null);
  });

  test("fails loudly when the marker is not a timestamp", () => {
    writeFileSync(sessionStartedAtPath(), "garbage");

    assert.throws(readSessionStartedAt, /does not hold a timestamp: 'garbage'/);
  });
});

describe("readPendingBackgroundTasks", () => {
  let dir;
  let child = null;
  let originalRunDir;

  beforeEach(() => {
    dir = mkdtempSync(path.join(os.tmpdir(), "crc-transcript-"));
    originalRunDir = process.env.CRC_RUN_DIR;
    process.env.CRC_RUN_DIR = dir;
  });

  afterEach(async () => {
    if (originalRunDir === undefined) delete process.env.CRC_RUN_DIR;
    else process.env.CRC_RUN_DIR = originalRunDir;
    if (child) await release(child);
    child = null;
    rmSync(dir, { recursive: true, force: true });
  });

  function writeTranscript(...entries) {
    const file = path.join(dir, "session.jsonl");
    writeFileSync(file, transcript(...entries));
    return file;
  }

  test("reads pending tasks from a transcript file", () => {
    const file = writeTranscript(agentLaunch("agent-a1b"));

    assert.deepEqual(readPendingBackgroundTaskIds(file), ["agent-a1b"]);
  });

  test("reports a background bash command while its process still writes to the output file", async () => {
    const outputFile = path.join(dir, "bq17zaptz.output");
    child = holdOpen(outputFile);
    await waitFor(() => isHeldOpenByAnyProcess(outputFile));
    const file = writeTranscript(backgroundBashLaunch("bq17zaptz", { outputFile }));

    assert.deepEqual(readPendingBackgroundTaskIds(file), ["bq17zaptz"]);
  });

  test("drops a background bash command whose process is gone even though it never notified", async () => {
    const outputFile = path.join(dir, "bq17zaptz.output");
    child = holdOpen(outputFile);
    await waitFor(() => isHeldOpenByAnyProcess(outputFile));
    const file = writeTranscript(backgroundBashLaunch("bq17zaptz", { outputFile }), agentLaunch("agent-a1b"));

    await release(child);

    assert.deepEqual(readPendingBackgroundTaskIds(file), ["agent-a1b"]);
  });

  test("keeps trusting the transcript for a bash launch that names no output file", () => {
    const file = writeTranscript(backgroundBashLaunch("bq17zaptz"));

    assert.deepEqual(readPendingBackgroundTaskIds(file), ["bq17zaptz"]);
  });

  test("keeps a Monitor whose deadline has not passed", () => {
    const file = writeTranscript(monitorLaunch("bmd7gpnov", { timeoutMs: 600_000, timestamp: new Date().toISOString() }));

    assert.deepEqual(readPendingBackgroundTaskIds(file), ["bmd7gpnov"]);
  });

  test("drops a Monitor whose deadline has passed even though it never notified", () => {
    const file = writeTranscript(
      monitorLaunch("bmd7gpnov", { timeoutMs: 60_000, timestamp: new Date(Date.now() - 61_000).toISOString() }),
      agentLaunch("agent-a1b"),
    );

    assert.deepEqual(readPendingBackgroundTaskIds(file), ["agent-a1b"]);
  });

  test("keeps a persistent Monitor long past its timeout", () => {
    const file = writeTranscript(
      monitorLaunch("bmd7gpnov", { timeoutMs: 60_000, persistent: true, timestamp: new Date(Date.now() - 3_600_000).toISOString() }),
    );

    assert.deepEqual(readPendingBackgroundTaskIds(file), ["bmd7gpnov"]);
  });

  test("drops launches from before the session start marker", () => {
    writeFileSync(sessionStartedAtPath(), "2026-09-07T10:05:00Z\n");
    const file = writeTranscript(
      { ...agentLaunch("old-agent"), timestamp: "2026-09-07T10:00:01.000Z" },
      { ...agentLaunch("new-agent"), timestamp: "2026-09-07T10:05:01.000Z" },
    );

    assert.deepEqual(readPendingBackgroundTaskIds(file), ["new-agent"]);
  });

  test("reports nothing when the hook payload carries no transcript path", () => {
    assert.deepEqual(readPendingBackgroundTaskIds(undefined), []);
    assert.deepEqual(readPendingBackgroundTaskIds(""), []);
  });

  test("reports nothing when the transcript file does not exist", () => {
    const dir = mkdtempSync(path.join(os.tmpdir(), "crc-transcript-"));
    try {
      assert.deepEqual(readPendingBackgroundTaskIds(path.join(dir, "missing.jsonl")), []);
    } finally {
      rmSync(dir, { recursive: true, force: true });
    }
  });

  test("fails loudly when the transcript path cannot be read", () => {
    const dir = mkdtempSync(path.join(os.tmpdir(), "crc-transcript-"));
    try {
      assert.throws(() => readPendingBackgroundTaskIds(dir), /EISDIR/);
    } finally {
      rmSync(dir, { recursive: true, force: true });
    }
  });
});
