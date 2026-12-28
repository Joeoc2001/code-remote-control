import { spawn, type ChildProcess } from "node:child_process";
import { createServer, type IncomingMessage } from "node:http";
import { once } from "node:events";
import { mkdtempSync, rmSync } from "node:fs";
import type { Socket } from "node:net";
import { tmpdir } from "node:os";
import { join } from "node:path";
import type { Writable } from "node:stream";
import { fileURLToPath } from "node:url";
import Dockerode from "dockerode";

const PTY_EXEC = fileURLToPath(new URL("./pty-exec.py", import.meta.url));

interface Exec {
  config: { Cmd: string[]; Env?: string[]; Tty?: boolean };
  process: ChildProcess | null;
  exitCode: number | null;
}

export interface FakeDockerDaemon {
  docker: Dockerode;
  execs: Exec[];
  stop: () => Promise<void>;
}

async function readJson(req: IncomingMessage): Promise<unknown> {
  const chunks: Buffer[] = [];
  let remaining = Number(req.headers["content-length"] ?? 0);
  while (remaining > 0) {
    const chunk = (req.read() as Buffer | null) ?? null;
    if (chunk === null) {
      await once(req, "readable");
      continue;
    }
    chunks.push(chunk);
    remaining -= chunk.length;
  }
  return chunks.length === 0 ? {} : JSON.parse(Buffer.concat(chunks).toString());
}

function frame(streamType: number, body: Buffer): Buffer {
  const header = Buffer.alloc(8);
  header[0] = streamType;
  header.writeUInt32BE(body.length, 4);
  return Buffer.concat([header, body]);
}

export async function startFakeDockerDaemon(env: NodeJS.ProcessEnv): Promise<FakeDockerDaemon> {
  const directory = mkdtempSync(join(tmpdir(), "crc-docker-"));
  const socketPath = join(directory, "docker.sock");
  const execs: Exec[] = [];
  const sockets = new Set<Socket>();

  function spawnExec(exec: Exec): ChildProcess {
    const { Cmd, Env = [], Tty } = exec.config;
    const execEnv = { ...env, ...Object.fromEntries(Env.map((entry) => entry.split(/=(.*)/s, 2))) };
    const child = Tty
      ? spawn("python3", [PTY_EXEC, ...Cmd], { env: execEnv, stdio: ["pipe", "pipe", "inherit", "pipe"] })
      : spawn(Cmd[0], Cmd.slice(1), { env: execEnv, stdio: ["ignore", "pipe", "pipe"] });
    child.on("exit", (code) => (exec.exitCode = code ?? 137));
    exec.process = child;
    return child;
  }

  const server = createServer(async (req, res) => {
    const path = new URL(req.url!, "http://docker");
    const [, id, action] = path.pathname.match(/\/exec\/(\d+)\/(\w+)$/) ?? [];
    const exec = id === undefined ? undefined : execs[Number(id)];
    if (/\/containers\/[^/]+\/exec$/.test(path.pathname)) {
      execs.push({ config: (await readJson(req)) as Exec["config"], process: null, exitCode: null });
      res.writeHead(201, { "Content-Type": "application/json" }).end(JSON.stringify({ Id: String(execs.length - 1) }));
    } else if (exec && action === "json") {
      const running = exec.process !== null && exec.exitCode === null;
      res.writeHead(200, { "Content-Type": "application/json" }).end(JSON.stringify({ ExitCode: exec.exitCode, Running: running }));
    } else if (exec && action === "resize") {
      (exec.process!.stdio[3] as Writable).write(`${path.searchParams.get("h")} ${path.searchParams.get("w")}\n`);
      res.writeHead(200).end();
    } else if (exec && action === "start") {
      await readJson(req);
      res.writeHead(200, { "Content-Type": "application/vnd.docker.multiplexed-stream" });
      const child = spawnExec(exec);
      child.stdout!.on("data", (chunk: Buffer) => res.write(frame(1, chunk)));
      child.stderr!.on("data", (chunk: Buffer) => res.write(frame(2, chunk)));
      child.on("close", () => res.end());
    } else {
      res.writeHead(404).end(JSON.stringify({ message: `no fake for ${req.method} ${req.url}` }));
    }
  });

  server.on("connection", (socket) => {
    sockets.add(socket);
    socket.on("close", () => sockets.delete(socket));
  });

  server.on("upgrade", (req, socket, head) => {
    const exec = execs[Number(req.url!.match(/\/exec\/(\d+)\/start$/)![1])];
    socket.write("HTTP/1.1 101 UPGRADED\r\nContent-Type: application/vnd.docker.raw-stream\r\nConnection: Upgrade\r\nUpgrade: tcp\r\n\r\n");
    const child = spawnExec(exec);
    req.resume();
    let bodyRemaining: number | null = null;
    const onInput = (chunk: Buffer) => {
      if (chunk.length === 0) return;
      bodyRemaining ??= chunk.toString().startsWith("{") ? Number(req.headers["content-length"]) : 0;
      const input = chunk.subarray(bodyRemaining);
      bodyRemaining = Math.max(0, bodyRemaining - chunk.length);
      if (input.length > 0) child.stdin!.write(input);
    };
    onInput(head);
    socket.on("data", onInput);
    socket.on("error", () => {});
    child.stdout!.on("data", (chunk: Buffer) => {
      if (socket.writable) socket.write(chunk);
    });
    child.on("close", () => socket.end());
  });

  server.listen(socketPath);
  await once(server, "listening");
  return {
    docker: new Dockerode({ socketPath }),
    execs,
    stop: async () => {
      for (const { process: child, exitCode } of execs) if (child && exitCode === null) child.kill("SIGKILL");
      for (const socket of sockets) socket.destroy();
      await new Promise((resolve) => server.close(resolve));
      rmSync(directory, { recursive: true });
    },
  };
}
