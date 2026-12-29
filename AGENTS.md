This is a repo for a web app which lets me manage containers for running remote coding-agent instances (Claude Code or the Google Antigravity CLI) on my home PC. It is built in Rust (axum, Leptos compiled to wasm, Tailwind with daisyUI) and integrates with Docker, GitHub and GitLab.

## Functionality

This app functions as a wrapper around Docker to spawn containers which each run a coding agent inside a mobile-friendly web terminal (xterm.js attached to the container's tmux session over a WebSocket).

## Repo setup

The repo is composed of 2 docker container definitions:
- `env` describes the container which is spun up for each agent instance, providing devtools and a sandbox;
- `app` gives the webserver.

These can both be found in `./docker`.

The Rust code is a workspace of three crates in `./crates`:

- `protocol` — Types and logic shared by the other two: configuration schema, container and task shapes, WebSocket messages, agent prompts and release logic.
- `server` — Two binaries. `crc-server` manages Docker containers, schedules tasks, relays terminals and logs over a WebSocket, and integrates with GitHub/GitLab. `crc-agent` runs *inside* each `env` container: `crc-agent serve` is the metadata server (`/api/code-status`, `/api/instance-status`), and `crc-agent hook …` is what both agent harnesses call from their hooks. `crc-agent` is built without the `server` feature so it stays small. The files and env each harness needs at container creation are in `src/harness`. A third binary, `ui-stub`, serves the client to the browser specs with stubbed API replies and the real realtime code.
- `client` — Leptos frontend, compiled to wasm by Trunk. The WebSocket reconnects through `leptos-use-websocket`; `src/recovery.rs` decides when a hung or silent one is replaced. `docker/client-build.sh install-assets` downloads xterm.js and daisyUI into the untracked `vendor/`, checked against the checksums pinned in that script; no npm is needed to build it.

`fixtures/parity` holds inputs and outputs recorded from the TypeScript implementation this replaced; Rust tests replay them.

The server and the `env` image share a contract: the image is tagged `contract-N` and labelled `crc.env.contract`, and the server refuses to create a container from any other number. When a change to one needs a matching change to the other, raise the number in `crates/server/src/docker.rs`, `docker/Dockerfile.env` and `.github/workflows/build.yml` together.

Correctness rules for the server:

- Change stored tasks only inside a `TaskStore` closure that re-checks its preconditions. Never hold a copy of a task across an `await` and write it back: the user may have paused, deleted or revoked it meanwhile.
- Every outgoing request needs a timeout.

## Building and testing

```
docker/client-build.sh install-tools ~/.local/bin
docker/client-build.sh install-assets
docker/client-build.sh build crates/client/dist
cargo build -p crc-server --bins
cargo test --workspace
npm ci
npm run typecheck && npm test
```

`npm test` runs the browser specs and the shell and hook tests in `tests/`, which stay in TypeScript and JavaScript. They use the binaries in `target/debug` and the client in `crates/client/dist`.

# Repo rules:
- Do not add superfluous comments. Your code should be self-documenting — ideally your code should contain no comments at all.
- Always prefer to fail fast and fail loudly over recovering from errors.
- The code is not licensed, and especially not under MIT. 
- We are the only user of the API — do not be afraid to change endpoint names and schemas.

## Debugging: viewing live logs from inside a dev/agent environment

Each agent runs inside a `crc-*` container that the CRC server spawned. From that
container you can watch live container logs by talking to the CRC server's own
HTTP API over the shared Docker network — no Docker socket is mounted in agent
containers, so this API is the way in.

Steps:

1. The server container is named `code-remote-control` and is reachable by that
   hostname on its internal port `3000` (the compose file maps `80:3000` on the
   host, but from inside the network you use `3000`). Every runner shares at least
   one Docker network with it, so `http://code-remote-control:3000` resolves.
2. Authentication: if the deployment sets `CRC_ACCESS_TOKEN`, send it as
   `Authorization: Bearer $CRC_ACCESS_TOKEN` or a `?access_token=...` query param.
   Self-hosted/dev deployments often leave it unset, in which case the API is open.
3. Find the container id you want. Your own short id is `hostname`; the full list
   (with names, repos, health) is `GET /api/containers`.
4. Stream live logs (this is `docker logs -f --tail 100`, stdout+stderr demuxed):

   ```
   curl -N http://code-remote-control:3000/api/containers/<id>/logs
   ```

   The response is Server-Sent Events; each line arrives as
   `data: {"log":"..."}`, and an `event: end` is sent when the stream closes.

Other useful read-only endpoints on the same server:

- `GET /api/containers` — all managed containers and their health.
- `GET /api/containers/:id/instance-status` — the agent's working/waiting state.
- `GET /api/containers/:id/code-status` — git branch, commit, PR/MR, pipeline.
- `GET /api/connections` — the most recent browser WebSocket connects, disconnects
  (with the reason) and refused handshakes, with the user agent. Each connect tells
  which page load it came from (`pageId`, `pageConnections`), why that page's last
  connection ended (`lastEnd`), how many handshakes hung since (`hungHandshakes`) and
  how long the page was hidden (`hiddenMs`).
  Held in memory, so a server restart clears it.

Note: the log endpoint only serves server-managed `crc-*` containers
(`assertManagedContainer` rejects anything else), so the CRC server's *own*
process logs are not exposed this way — only agent-container logs are.
