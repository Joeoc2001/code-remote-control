import { spawn } from "node:child_process";
import { once } from "node:events";
import { Duplex, type Writable } from "node:stream";
import { fileURLToPath } from "node:url";
import type { TerminalSize } from "./protocol.ts";
import type { TerminalAttachment } from "./ui-stub.ts";

const PTY_EXEC = fileURLToPath(new URL("./pty-exec.py", import.meta.url));

export async function attachTmux(session: string, size: TerminalSize, env: NodeJS.ProcessEnv): Promise<TerminalAttachment> {
  const child = spawn("python3", [PTY_EXEC, "tmux", "-u", "attach", "-t", session], {
    env: { ...env, TERM: "xterm-256color" },
    stdio: ["pipe", "pipe", "inherit", "pipe"],
  });
  const exited = once(child, "exit");
  await once(child, "spawn");
  const sizes = child.stdio[3] as Writable;
  const resize = async ({ cols, rows }: TerminalSize): Promise<void> => {
    sizes.write(`${rows} ${cols}\n`);
  };
  sizes.on("error", () => {});
  child.stdin!.on("error", () => {});
  await resize(size);
  return {
    stream: Duplex.from({ readable: child.stdout!, writable: child.stdin! }),
    resize,
    exitReason: async () => {
      const [code] = await exited;
      return `The agent's terminal session is not running (tmux exited with status ${code})`;
    },
    dispose: async () => {
      child.kill("SIGKILL");
      await exited;
    },
  };
}
