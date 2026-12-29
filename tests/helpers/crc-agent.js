const { execFileSync, spawn, spawnSync } = require("node:child_process");
const { existsSync, mkdirSync, mkdtempSync, readFileSync, readdirSync, readlinkSync, realpathSync, rmSync, statSync, writeFileSync } = require("node:fs");
const os = require("node:os");
const path = require("node:path");

const CRC_AGENT_BIN = path.resolve(process.env.CRC_AGENT_BIN || path.join(__dirname, "..", "..", "target", "debug", "crc-agent"));
const INSTANCE_STATES = ["working", "waiting", "awaiting-background", "finished"];
const ACTIVITY_REFRESH_MS = 60_000;

if (!existsSync(CRC_AGENT_BIN)) {
  throw new Error(`${CRC_AGENT_BIN} does not exist: run 'cargo build --bin crc-agent' or set CRC_AGENT_BIN`);
}

function runAgentHook(args, { payload = {}, env = {} } = {}) {
  return execFileSync(CRC_AGENT_BIN, ["hook", ...args], {
    input: JSON.stringify(payload),
    encoding: "utf-8",
    stdio: ["pipe", "pipe", "pipe"],
    env: { PATH: process.env.PATH, ...env },
  });
}

function tryAgentHook(args, { env = {}, input = "{}" } = {}) {
  return spawnSync(CRC_AGENT_BIN, ["hook", ...args], { input, encoding: "utf-8", env: { PATH: process.env.PATH, ...env } });
}

function writeInstanceStatus(statusPath, state) {
  const inode = () => (existsSync(statusPath) ? statSync(statusPath).ino : null);
  const before = inode();
  const args = state === undefined ? ["instance-status"] : ["instance-status", String(state)];
  runAgentHook(args, { env: { CRC_INSTANCE_STATUS_PATH: statusPath } });
  return inode() !== before;
}

function taskDescriptionFor(prompt, { resumePrompt } = {}) {
  const runDir = mkdtempSync(path.join(os.tmpdir(), "crc-task-description-"));
  try {
    runAgentHook(["task-description"], {
      payload: { prompt },
      env: { CRC_RUN_DIR: runDir, ...(resumePrompt === undefined ? {} : { CRC_RESUME_PROMPT: resumePrompt }) },
    });
    const file = path.join(runDir, "crc-current-task-description");
    return existsSync(file) ? readFileSync(file, "utf-8").replace(/\n$/, "") : null;
  } finally {
    rmSync(runDir, { recursive: true, force: true });
  }
}

function readPendingBackgroundTasks(transcriptPath, { runDir, since = null } = {}) {
  const root = mkdtempSync(path.join(os.tmpdir(), "crc-background-tasks-"));
  try {
    const workspace = path.join(root, "workspace");
    mkdirSync(workspace);
    if (since !== null) writeFileSync(path.join(root, "crc-session-started-at"), `${since}\n`);
    const statusPath = path.join(root, "crc-instance-status.json");
    const stop = () =>
      runAgentHook(["git-hygiene"], {
        payload: { session_id: path.basename(root), transcript_path: transcriptPath, stop_hook_active: true },
        env: { HOME: root, CRC_WORKSPACE_DIR: workspace, CRC_RUN_DIR: runDir ?? root, CRC_INSTANCE_STATUS_PATH: statusPath },
      });
    const challenge = stop();
    if (challenge !== "" && stop() !== "") throw new Error(`crc-agent challenged the same shells twice: ${challenge}`);
    const status = JSON.parse(readFileSync(statusPath, "utf-8"));
    return status.pendingTasks ?? [];
  } finally {
    rmSync(root, { recursive: true, force: true });
  }
}

function pendingBackgroundTasks(transcript, options) {
  const dir = mkdtempSync(path.join(os.tmpdir(), "crc-transcript-"));
  try {
    const file = path.join(dir, "session.jsonl");
    writeFileSync(file, transcript);
    return readPendingBackgroundTasks(file, options);
  } finally {
    rmSync(dir, { recursive: true, force: true });
  }
}

function unlessGone(read, fallback) {
  try {
    return read();
  } catch (error) {
    if (["ENOENT", "EACCES", "ESRCH"].includes(error.code)) return fallback;
    throw error;
  }
}

function isHeldOpenByAnyProcess(file) {
  const target = existsSync(file) ? realpathSync(file) : file;
  return readdirSync("/proc")
    .filter((name) => /^\d+$/.test(name) && Number(name) !== process.pid)
    .flatMap((pid) => unlessGone(() => readdirSync(`/proc/${pid}/fd`), []).map((fd) => `/proc/${pid}/fd/${fd}`))
    .some((fd) => unlessGone(() => readlinkSync(fd), null) === target);
}

async function startMetadataServer(env = {}) {
  const child = spawn(CRC_AGENT_BIN, ["serve"], {
    env: { PATH: process.env.PATH, CRC_METADATA_PORT: "0", ...env },
    stdio: ["ignore", "pipe", "inherit"],
  });
  const port = await new Promise((resolve, reject) => {
    let stdout = "";
    child.once("error", reject);
    child.once("exit", (code) => reject(new Error(`crc-agent serve exited with status ${code}`)));
    child.stdout.on("data", (chunk) => {
      stdout += chunk;
      const match = stdout.match(/^Container metadata server listening on port (\d+)\n/);
      if (match) resolve(Number(match[1]));
    });
  });
  return {
    port,
    url: `http://127.0.0.1:${port}`,
    stop: async () => {
      const exited = new Promise((resolve) => child.once("close", resolve));
      child.kill("SIGTERM");
      await exited;
    },
  };
}

module.exports = {
  ACTIVITY_REFRESH_MS,
  CRC_AGENT_BIN,
  INSTANCE_STATES,
  isHeldOpenByAnyProcess,
  pendingBackgroundTasks,
  readPendingBackgroundTasks,
  runAgentHook,
  startMetadataServer,
  taskDescriptionFor,
  tryAgentHook,
  writeInstanceStatus,
};
