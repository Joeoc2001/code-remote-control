import crypto from "node:crypto";
import type { Duplex } from "node:stream";
import type Dockerode from "dockerode";
import { demuxLogBuffer } from "./docker-stream.js";
import type { TerminalSize } from "./types.js";

const TERMINAL_ID_ENV = "CRC_TERMINAL_ID";
const TERMINATE_ATTEMPTS = 20;
const TERMINATE_RETRY_MS = 250;

const KILL_BY_TERMINAL_ID = `for environ in /proc/[0-9]*/environ; do
  if grep -qszxF "${TERMINAL_ID_ENV}=$1" "$environ"; then
    pid="\${environ#/proc/}"
    kill "\${pid%/environ}"
  fi
done`;

export interface TerminalAttachment {
  stream: Duplex;
  resize: (size: TerminalSize) => Promise<void>;
  exitReason: () => Promise<string>;
  dispose: () => Promise<void>;
}

export async function execInContainer(container: Dockerode.Container, cmd: string[]): Promise<void> {
  const exec = await container.exec({ Cmd: cmd, AttachStdout: true, AttachStderr: true });
  const stream = await exec.start({});
  const chunks: Buffer[] = [];
  await new Promise<void>((resolve, reject) => {
    stream.on("data", (chunk: Buffer) => chunks.push(chunk));
    stream.on("end", resolve);
    stream.on("error", reject);
  });
  const { ExitCode } = await exec.inspect();
  if (ExitCode !== 0) {
    const output = demuxLogBuffer(Buffer.concat(chunks)).trim();
    throw new Error(`'${cmd.slice(0, 3).join(" ")}' exited with status ${ExitCode} in container ${container.id}: ${output}`);
  }
}

function isContainerGone(err: unknown): boolean {
  const { statusCode } = err as { statusCode?: number };
  return statusCode === 404 || statusCode === 409;
}

async function terminate(container: Dockerode.Container, exec: Dockerode.Exec, terminalId: string): Promise<void> {
  for (let attempt = 0; attempt < TERMINATE_ATTEMPTS; attempt++) {
    try {
      if ((await exec.inspect()).ExitCode !== null) return;
      await execInContainer(container, ["sh", "-c", KILL_BY_TERMINAL_ID, "sh", terminalId]);
    } catch (err) {
      if (isContainerGone(err)) return;
      throw err;
    }
    await new Promise((resolve) => setTimeout(resolve, TERMINATE_RETRY_MS));
  }
  throw new Error(`Terminal ${terminalId} is still attached to container ${container.id} after ${TERMINATE_ATTEMPTS} attempts to end it`);
}

export async function attachTmux(
  container: Dockerode.Container,
  session: string,
  size: TerminalSize,
): Promise<TerminalAttachment> {
  const terminalId = crypto.randomUUID();
  const exec = await container.exec({
    Cmd: ["tmux", "-u", "attach", "-t", session],
    Env: ["TERM=xterm-256color", `${TERMINAL_ID_ENV}=${terminalId}`],
    Tty: true,
    AttachStdin: true,
    AttachStdout: true,
    AttachStderr: true,
  });
  const stream = await exec.start({ hijack: true, stdin: true, Tty: true });

  let lastResize: Promise<unknown> = Promise.resolve();
  const resize = async ({ cols, rows }: TerminalSize): Promise<void> => {
    const resized = lastResize.then(() => exec.resize({ w: cols, h: rows }));
    lastResize = resized.catch(() => {});
    await resized;
  };
  const dispose = async (): Promise<void> => {
    stream.destroy();
    await terminate(container, exec, terminalId);
  };

  stream.on("error", (err) => console.error(`Terminal ${terminalId} stream failed:`, err));
  resize(size).catch((err) => console.error(`Could not size terminal ${terminalId}:`, err));

  return {
    stream,
    resize,
    exitReason: async () => {
      const { ExitCode } = await exec.inspect();
      return ExitCode === null
        ? "The connection to the container was lost"
        : `The agent's terminal session is not running (tmux exited with status ${ExitCode})`;
    },
    dispose,
  };
}
