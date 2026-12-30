This is a repo for a web app which lets me manage containers for running remote coding-agent instances (Claude Code or the Google Antigravity CLI) on my home PC. It is built in Rust (axum, Leptos compiled to wasm, Tailwind with daisyUI) and integrates with Docker, GitHub and GitLab.

## Functionality

This app functions as a wrapper around Docker to spawn containers which each run a coding agent inside a mobile-friendly web terminal (xterm.js attached to the container's tmux session over a WebSocket).

## Repo setup

The repo is composed of 2 docker container definitions:
- `env` describes the container which is spun up for each agent instance, providing devtools and a sandbox;
- `app` gives the webserver.

These can both be found in `./docker`.

The Rust code is a workspace of four crates in `./crates`:

- `protocol` — Types and logic shared by the others: configuration schema, container and task shapes, WebSocket messages, agent prompts and release logic.
- `server` — Two binaries. `crc-server` manages Docker containers, schedules tasks, relays terminals and logs over a WebSocket, and integrates with GitHub/GitLab. `crc-agent` runs *inside* each `env` container: `crc-agent serve` is the metadata server (`/api/code-status`, `/api/instance-status`), and `crc-agent hook …` is what both agent harnesses call from their hooks. `crc-agent` is built without the `server` feature so it stays small. The files and env each harness needs at container creation are in `src/harness`.
- `client` — Leptos frontend, compiled to wasm by Trunk. The WebSocket reconnects through `leptos-use-websocket` after it closes, and `src/realtime.rs` opens a fresh one whenever the page becomes visible. `docker/client-build.sh install-assets` downloads xterm.js and daisyUI into the untracked `vendor/`, checked against the checksums pinned in that script; no npm is needed to build it.
- `ui-tests` — Tests of the live-update connection and of the client in a real browser, driven by `playwright-rs`. Each test starts its own `Stub` server, which serves the client with stubbed API replies and the real realtime code, and fails if the page makes a request it did not stub.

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
cargo test --workspace --exclude crc-ui-tests
cargo run -p crc-ui-tests --example install-browsers -- chromium webkit
cargo test -p crc-ui-tests -- --test-threads 8
```

The `crc-ui-tests` run uses the client in `crates/client/dist` (or `CRC_CLIENT_DIST`) and the browser named by `CRC_BROWSER`: `chromium`, the default, or `webkit`. The container script and hook tests are in `crates/server/tests/agent_container`.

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
- `GET /api/containers/statuses` — both statuses below for every running container, keyed by id.
- `GET /api/containers/:id/instance-status` — the agent's working/waiting state.
- `GET /api/containers/:id/code-status` — git branch, commit, PR/MR, pipeline.

Note: the log endpoint only serves server-managed `crc-*` containers
(`assertManagedContainer` rejects anything else), so the CRC server's *own*
process logs are not exposed this way — only agent-container logs are.
