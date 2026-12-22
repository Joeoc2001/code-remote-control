import type { Request, Response, NextFunction, RequestHandler } from "express";
import type { IncomingMessage } from "node:http";
import type { Socket } from "node:net";
import httpProxy from "http-proxy";
import { createProxyMiddleware } from "http-proxy-middleware";
import { loadConfigurations } from "./config.js";
import { listContainers, CONTAINER_INTERNAL_PORT } from "./docker.js";
import { isWebSocketAuthorized } from "./auth.js";

const TARGET_CACHE_TTL_MS = 5000;
const WS_RESOLVE_TIMEOUT_MS = 5000;
const WS_HANDSHAKE_TIMEOUT_MS = 10000;

const proxyCache = new Map<string, RequestHandler>();

function hostname(host: string | undefined): string | null {
  if (!host) return null;
  return host.split(":")[0].toLowerCase();
}

async function computeTarget(host: string): Promise<string | null> {
  const config = await loadConfigurations();
  const rootDomain = config.root_domain;
  if (!rootDomain) return null;

  const rootDomainPattern = rootDomain.replace(/\./g, "\\.");
  const subdomainMatch = host.match(new RegExp(`^(.+)\\.${rootDomainPattern}$`, "i"));
  if (!subdomainMatch) return null;

  const subdomain = subdomainMatch[1];
  const containers = await listContainers();
  const container = containers.find((c) => c.subdomain === subdomain);
  if (!container) return null;

  return `http://${container.name}:${CONTAINER_INTERNAL_PORT}`;
}

export function createTargetResolver(
  compute: (host: string) => Promise<string | null>,
  ttlMs: number,
): (host: string | undefined) => Promise<string | null> {
  const cache = new Map<string, { target: string; expiresAt: number }>();
  return async (host) => {
    const name = hostname(host);
    if (!name) return null;

    const cached = cache.get(name);
    if (cached && cached.expiresAt > Date.now()) {
      return cached.target;
    }

    const target = await compute(name);
    if (target === null) {
      cache.delete(name);
    } else {
      cache.set(name, { target, expiresAt: Date.now() + ttlMs });
    }
    return target;
  };
}

const resolveTarget = createTargetResolver(computeTarget, TARGET_CACHE_TTL_MS);

function proxyFor(target: string): RequestHandler {
  let handler = proxyCache.get(target);
  if (!handler) {
    handler = createProxyMiddleware({ target, changeOrigin: true });
    proxyCache.set(target, handler);
  }
  return handler;
}

export async function proxyMiddleware(req: Request, res: Response, next: NextFunction): Promise<void> {
  try {
    const target = await resolveTarget(req.get("host"));
    if (!target) {
      next();
      return;
    }
    proxyFor(target)(req, res, next);
  } catch (err) {
    next(err);
  }
}

export interface WsUpgradeOptions {
  isAuthorized: (req: IncomingMessage) => boolean;
  resolveTarget: (host: string | undefined) => Promise<string | null>;
  resolveTimeoutMs: number;
  handshakeTimeoutMs: number;
}

function withTimeout<T>(promise: Promise<T>, ms: number, message: string): Promise<T> {
  let timer: ReturnType<typeof setTimeout>;
  const timeout = new Promise<never>((_, reject) => {
    timer = setTimeout(() => reject(new Error(message)), ms);
  });
  return Promise.race([promise, timeout]).finally(() => clearTimeout(timer));
}

export function createWsUpgradeHandler(
  options: WsUpgradeOptions,
): (req: IncomingMessage, socket: Socket, head: Buffer) => Promise<void> {
  const proxy = httpProxy.createProxyServer();
  proxy.on("proxyReqWs", (proxyReq, req) => {
    const timer = setTimeout(() => {
      proxyReq.destroy(
        new Error(`WS handshake with the container for ${req.headers.host} timed out after ${options.handshakeTimeoutMs}ms`),
      );
    }, options.handshakeTimeoutMs);
    const clear = () => clearTimeout(timer);
    proxyReq.once("upgrade", clear);
    proxyReq.once("response", clear);
    proxyReq.once("error", clear);
    proxyReq.once("close", clear);
  });

  return async (req, socket, head) => {
    try {
      if (!options.isAuthorized(req)) {
        socket.destroy();
        return;
      }

      const target = await withTimeout(
        options.resolveTarget(req.headers.host),
        options.resolveTimeoutMs,
        `Resolving the WS target for ${req.headers.host} timed out after ${options.resolveTimeoutMs}ms`,
      );
      if (!target) {
        socket.destroy();
        return;
      }

      proxy.ws(req, socket, head, { target }, (err) => {
        console.error("WS proxy error:", err);
        socket.destroy();
      });
    } catch (err) {
      console.error("WS upgrade error:", err);
      socket.destroy();
    }
  };
}

export const wsUpgradeHandler = createWsUpgradeHandler({
  isAuthorized: isWebSocketAuthorized,
  resolveTarget,
  resolveTimeoutMs: WS_RESOLVE_TIMEOUT_MS,
  handshakeTimeoutMs: WS_HANDSHAKE_TIMEOUT_MS,
});
