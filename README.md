# code-remote-control

A web app for managing Docker containers that each run a coding agent — Claude Code or the Google Antigravity CLI (`agy`) — inside a mobile-friendly web terminal.

## Prerequisites

- Docker
- GitHub token for repository access
- A Claude OAuth token per configuration (run `claude setup-token`, or copy the
  `claudeAiOauth` block from a logged-in `~/.claude/.credentials.json`) for
  configurations that run Claude Code
- A Gemini API key (billed per token) or a captured Google sign-in token
  (billed to the account's subscription) per configuration that runs the
  Antigravity CLI

## Setup

Create your environment configuration file to specify the modes a container can be started in:

```json
{
    "git": {
        "username": "joeoc2001-ai",
        "email": "joeoc2625.ai@gmail.com"
    },
    "gitlab_url": "https://gitlab.example.com",
    "configurations": [
        {
            "name": "claude-default",
            "oauth": {
                "accessToken": "sk-ant-oat01-...",
                "refreshToken": "sk-ant-ort01-...",
                "expiresAt": 1812345678000,
                "scopes": ["user:inference", "user:profile"],
                "subscriptionType": "max"
            },
            "docker": {
                "network_mode": "bridge",
                "networks": ["runner-network"],
                "shm_size": 2147483648,
                "nano_cpus": 4000000000,
                "memory": 8589934592,
                "binds": [
                    "/srv/cache/claude:/workspace/.cache"
                ],
                "mounts": [
                    { "type": "volume", "source": "claude-npm-cache", "target": "/root/.npm" }
                ],
                "cdi_devices": ["nvidia.com/gpu=all"]
            },
            "claude": {
                "model": "claude-opus-4-8"
            }
        },
        {
            "name": "gemini-default",
            "agent": "antigravity",
            "gemini": {
                "api_key": "..."
            },
            "antigravity": {
                "model": "..."
            }
        }
    ]
}
```

The `agent` key and the `oauth`, `claude`, `gemini`, `antigravity`, `env`, and
`docker` blocks can also appear at the top level of the file, where they act as defaults for every configuration. A
configuration's own block is merged over the top-level one key by key — e.g. a
top-level `env` of `{"FOO": "1", "BAR": "2"}` combined with a configuration
`env` of `{"BAR": "3", "BAZ": "4"}` yields `{"FOO": "1", "BAR": "3", "BAZ":
"4"}`.

Each configuration runs one agent harness, chosen by `agent`: `claude` (the
default, so files written before this key existed keep working) or
`antigravity`. A `claude` configuration must end up with an `oauth` block and an
`antigravity` configuration with a `gemini` block, either its own or the
top-level default; the file is rejected at load time otherwise. The UI shows the
agent next to each configuration name and on each container. Because a task
picks a configuration per step, a task can mix agents — for example Antigravity
for `create_issue` and `review`, Claude Code for everything else.

The `docker` block accepts both `binds` (Docker's short-form `"src:dst[:opts]"`
strings) and `mounts`, which follows Docker's structured `HostConfig.Mounts` with
snake_case keys: `type` (`bind`, `volume` or `tmpfs`), `source`, `target`,
`read_only`, `consistency`, and the per-type `bind_options.propagation`,
`volume_options` (`no_copy`, `labels`, `driver_config.{name,options}`) and
`tmpfs_options` (`size_bytes`, `mode`). A bind mount needs a `source`, a tmpfs
mount must not have one, each `*_options` block is only allowed on its own
mount type, and a `driver_config`, if given, must have a `name`; omit it to use
Docker's default volume driver. Named volumes
created through `mounts` outlive the container (only anonymous volumes are
removed with it), which makes them suitable for caches shared between
containers. As with every other `docker` key, a configuration's `mounts`
replaces the top-level default list rather than extending it.

Each configuration carries its own Claude OAuth credentials in the `oauth` block;
the server writes them to `~/.claude/.credentials.json` inside the container at
create time, so different configurations can use different tokens. Provide a
`refreshToken`/`expiresAt` for auto-refresh, or use a long-lived token from
`claude setup-token`.

The optional `claude` block is merged into the container's `~/.claude/settings.json`
(the server force-injects the git-hygiene/task/instance-status hooks and an
autonomous permission mode). Put any Claude Code settings here, e.g. `model`.

### Antigravity configurations

An `antigravity` configuration authenticates in one of two ways, chosen by
which key its `gemini` block sets — exactly one of them, or the configuration is
rejected at load time (a configuration-level block is merged over the top-level
`gemini` default, so a top-level `api_key` cannot be combined with a
configuration-level `oauth` or vice versa):

- `gemini.api_key` — a Gemini API key, billed per token through the Gemini API.
  The server passes it to the container as `GEMINI_API_KEY` and forces
  `modelProvider: "gemini"` in the CLI settings (without it the CLI ignores the
  key).
- `gemini.oauth` — a Google sign-in, billed to that account's subscription
  quota. The block is the content of the token file the CLI writes after a
  sign-in; the server writes it verbatim to
  `~/.gemini/antigravity-cli/antigravity-oauth-token` (mode `0600`) inside the
  container, sets no `GEMINI_API_KEY`, and removes any `modelProvider` from the
  settings so the CLI uses the signed-in account.

To capture a sign-in token, sign in once in any container or machine that has
`agy` but no D-Bus session bus (the CLI then stores the sign-in in a file
instead of the OS keyring), with `GEMINI_API_KEY` unset and no `modelProvider`
in `~/.gemini/antigravity-cli/settings.json`:

1. Run `agy` and choose a login method: "Google OAuth" for a personal Google AI
   plan, or "Use a Google Cloud project" and then "Gemini subscription" for a
   licence held through Google Cloud.
2. Open the printed URL, sign in, and paste the authorization code back into
   the terminal.
3. Check `agy usage` reports the plan you expect.
4. Copy the JSON in `~/.gemini/antigravity-cli/antigravity-oauth-token` into the
   configuration's `gemini.oauth` block.

The block must carry `auth_method` (`consumer` for a personal account, `gcp`
for a Google Cloud project) and `token.refresh_token`; every other field of the
file is passed through untouched. The tokens can be kept in the secrets file:

```json
{
  "name": "gemini-subscription",
  "agent": "antigravity",
  "gemini": {
    "oauth": {
      "auth_method": "consumer",
      "token": {
        "access_token": "${secret:GEMINI_ACCESS_TOKEN}",
        "refresh_token": "${secret:GEMINI_REFRESH_TOKEN}",
        "token_type": "Bearer",
        "expiry": "2026-01-01T00:00:00Z"
      }
    }
  }
}
```

Each container gets its own copy of the token and refreshes its access token
itself, so the copy in the configuration only needs a valid refresh token. The
subscription quota is shared by every container signed in to the same account.
A signed-out `agy` waits at a login screen instead of exiting, so the server
marks each Antigravity container with how it authenticates
(`CRC_ANTIGRAVITY_AUTH`), and a Google sign-in container runs `agy usage` before
starting the session and exits with the CLI's message if the sign-in could not
be verified — even if its `env` block happens to set `GEMINI_API_KEY`. `agy usage` fails
the same way whether the sign-in was rejected or Google could not be reached,
so if it was a network problem (for example, after a host reboot before the
network is up), restart the container once the network is back. Only if the
sign-in is missing, revoked or expired, capture a fresh token and recreate the
container — recreating it discards the work in `/workspace`.

This sign-in path has only been exercised against the real CLI with fake
tokens. The first time you use a real one, check that a second container started
from the same configuration is accepted without a prompt, that both keep working
side by side, and that they still work after the access token expires (about an
hour).

The optional `antigravity` block is merged into the container's
`~/.gemini/antigravity-cli/settings.json`; the server forces
`toolPermission: "always-proceed"`, `/workspace` in `trustedWorkspaces`, and
adds `command(*)`, `write_file(*)`, `read_file(*)`, `read_url(*)` and `mcp(*)`
to `permissions.allow`. It also writes
`~/.gemini/antigravity-cli/cache/onboarding.json` with onboarding marked
complete (the enterprise onboarding too when the sign-in's `auth_method` is
`gcp`), which skips the CLI's first-run colour-scheme and Terms of Service
screens — by configuring an `antigravity` configuration you are accepting
Google's Antigravity CLI terms yourself.

The same hook scripts serve both harnesses, started with `--harness antigravity`
from `~/.gemini/config/hooks.json`. Antigravity has fewer events than Claude
Code, so the mapping is:

| Behaviour | Claude Code | Antigravity |
|---|---|---|
| Record the task description, mark working | `UserPromptSubmit` | `PreInvocation` (before every model call) |
| Mark waiting on a question | `PreToolUse` on `AskUserQuestion` | `PreToolUse` on `ask_question` / `ask_permission` |
| Mark waiting on a permission prompt | `Notification` | none — `always-proceed` means none should appear |
| Mark working after a tool, activity heartbeat | `PostToolUse` | `PostToolUse` |
| Git hygiene and CI watch at the end of a turn | `Stop`, replying `block` | `Stop`, replying `continue` |
| Nag once per turn | `stop_hook_active` | `executionNum > 0` |
| `awaiting-background` | transcript scan, with a task list | `fullyIdle: false`, without a task list |
| Mark finished when the session goes away | `SessionEnd` | the session launcher, after `agy` exits cleanly |

Known limitations under Antigravity: the status never lists the individual
background tasks (so the "stop your idle shells" reminder never fires and the
stall poke falls back to its generic wording); a turn the user cancels is
recorded as `waiting` rather than nagged about; and Antigravity only reads
`AGENTS.md` / `GEMINI.md`, so a repository whose only instructions are in
`CLAUDE.md` gives it none.

The instance-status hooks record what the agent is doing, as one of four states:
`working`, `waiting`, `awaiting-background`, or `finished`. Submitting a prompt
marks the instance as working; an AskUserQuestion or permission prompt marks it
`waiting` until the answer resumes the turn; the Stop hook marks it finished once
it lets Claude stop (it stays working while the git-hygiene hook blocks the
stop); and a SessionEnd hook marks it finished when the session goes away without
a Stop event.

Claude Code fires Stop at the end of every turn, including the turn in which the
agent launches background work (background subagents, `run_in_background` Bash,
`Monitor`) and ends its response to wait for the results. So before allowing a stop, the
git-hygiene hook scans the session transcript it is handed for background tasks
that have been launched but have not notified yet, and records
`awaiting-background` instead of `finished` when any are still outstanding — the
stop itself is still allowed, so the notification wakes the agent as usual, and
the next Stop after the work lands records `finished`. The status file lists each
outstanding task as `{ id, kind, label }`, where `kind` is `shell`, `monitor`,
`agent` or `remote` and `label` is the description the agent gave when launching it.

A `Monitor` notifies once per line its source prints, so only a notification
that carries a status (its source ended) clears it, as does the agent stopping
it with `TaskStop`. Only a non-persistent monitor has a deadline (launch time plus
its timeout), after which it is dropped; a persistent one stays pending until its
source ends or it is stopped with `TaskStop`. Monitors are not challenged at stop
time like background shells below, because each event starts a new turn and the
challenge would fire after every one; the badge counts them as shells.

Background shells are different from agents: a shell that never exits (a "wait
until X" loop, a watcher, a dev server) never notifies, so it would hold the
container on `awaiting-background` forever. So the first time a turn ends with
background shells still running, the hook blocks the stop and lists them,
asking the agent to stop any it is no longer waiting on. If the agent ends
its turn again with the same shells running, the hook accepts that it really is
waiting on them and records `awaiting-background`.

The uncommitted/unpushed check runs before the background check, so a dirty tree
is still reported while background work is pending. The CI watch only runs once
no background work is outstanding.

The state lives in `/run/crc-instance-status.json` inside the container, is served
by the container metadata server on `/api/instance-status`, proxied by the app on
`/api/containers/:id/instance-status` and `/api/containers/statuses`, and shown as a
Working/Waiting/Waiting-on-shells/Waiting-on-agents/Finished badge in the UI
("Waiting on background tasks" when both kinds are outstanding).

Alongside `updatedAt` (the time the state last changed, which the badge and card
ordering use), the status file carries a `lastActivityAt` heartbeat. Every hook
invocation (each prompt and each completed tool call) refreshes it, but while
the state is unchanged the hook rewrites the file at most once a minute and
keeps the original `updatedAt`. Files written by older hooks without
`lastActivityAt` fall back to `updatedAt`.

Known limitation: interrupting a turn from the terminal (Esc) fires no hook, so the
badge keeps reading "Working" until the next stop or session end. The badge tooltip
shows when the state last changed, which makes a stale "Working" recognisable.

When a task's agent stalls, the server pokes it by typing a one-line prompt into
the container's tmux session (named by `CRC_TMUX_SESSION`, which the server passes
to the container) with `docker exec tmux send-keys`, followed by Enter.

The `docker` block is optional per configuration. It maps directly to Docker host config fields in snake_case (for example `network_mode`, `cap_add`, `runtime`, `restart_policy`, `ulimits`, and `devices`). Configure per-runner network attachment with `docker.networks`. Unknown keys in the `docker` block are rejected at load time.

`docker.auto_remove` may only be `false`: a container that deletes itself on exit
takes the workspace and the Claude Code transcripts with it, so the session could
never be resumed. Configs that enable it are rejected at load time.

For GPU passthrough, list fully qualified CDI device names in `cdi_devices`, as
shown above. This is the equivalent of `docker run --device nvidia.com/gpu=all`: the
host daemon needs CDI enabled (`features.cdi`) and a generated NVIDIA CDI spec (on
NixOS, `hardware.nvidia-container-toolkit.enable = true`). The legacy
`--gpus`/`nvidia` driver form is not supported. Prefer a dedicated GPU configuration
over the top-level defaults so only agents that need the GPU get device access.

A container that is given an NVIDIA GPU (`nvidia.com/gpu=...`) also gets a Docker
healthcheck, `/opt/crc/check-gpu.sh`. It runs every minute and passes only if
`nvidia-smi` lists a GPU and Vulkan offers an NVIDIA device, not just the llvmpipe
software renderer. A failing check does not stop the container: its card reads
"Running · GPU unavailable", and running the script in the container's terminal
prints the reason. The card needs Docker 29 or newer on the host, the first version
whose container list reports healthcheck results.

The optional top-level `merge_method` (`"merge"`, `"squash"`, or `"rebase"`)
controls how Tasks merge PRs. On GitLab only `"squash"` changes behaviour (the
project's own merge method setting governs the rest).

Launch web server docker container:
```
services:
  code-remote-control:
    image: ghcr.io/joeoc2001/code-remote-control:latest
    container_name: code-remote-control
    ports:
      - "80:3000"
    environment:
      GITHUB_TOKEN: ghp_...
      GITHUB_MERGE_TOKEN: github_pat_...
      CRC_ACCESS_TOKEN: choose-a-long-random-secret
    volumes:
      - ./environments.json:/configs/environments.json:ro
      - ./secrets.json:/configs/secrets.json:ro
      - ./data:/data
      - /var/run/docker.sock:/var/run/docker.sock
    networks:
      - runner-network
    restart: always
    stop_grace_period: 30s
```

Agent containers are created from
`ghcr.io/joeoc2001/code-remote-control-env:contract-2`, which the server pulls by
itself; override the image with `CRC_ENV_IMAGE`. The number is the contract between
the server and that image. The server refuses to create a container from an image
labelled with a different contract, or with none, and the error names the tag to use.
Containers that already exist keep working when the server is upgraded.

The configuration is read from `/configs/environments.json`; override the path with `CRC_CONFIG_PATH`.

Secrets can be kept out of `environments.json` in a separate JSON file of
name/value string pairs, read from `/configs/secrets.json` (override the path
with `CRC_SECRETS_PATH`):

```json
{
  "CLAUDE_ACCESS_TOKEN": "sk-ant-oat01-...",
  "NPM_TOKEN": "npm_..."
}
```

Any string value in `environments.json` can then refer to a secret as
`${secret:NAME}`, on its own or inside a longer string:

```json
"oauth": { "accessToken": "${secret:CLAUDE_ACCESS_TOKEN}" },
"env": { "NPM_TOKEN": "${secret:NPM_TOKEN}" }
```

A reference to a secret that is not defined logs a warning at startup and is
replaced with an empty string. The secrets file is optional at its default
path; if `CRC_SECRETS_PATH` is set, the file must exist.

Note that the runners must be accessible from the CRC server, so must share at least one docker network.

The `/data` volume holds Task state (`tasks.json` plus captured per-attempt log
tails), the quick-prompts (`quick-prompts.json`, including each prompt's
perpetual flag, stored configuration and the PRs/MRs it has opened), the
watched repositories (`watched-repos.json`, including the PRs/MRs each watch
has already handled) and the configuration templates you have saved
(`config-templates.json`) so all of them survive server restarts. Override the
location with `CRC_STATE_DIR`. Without the volume, tasks, quick-prompts, watched
repositories and templates are lost whenever the container is recreated.

A quick-prompt marked perpetual on the Quick-prompts page relaunches itself as
a brand-new task once its last task has merged and its issue is closed (after
every stage), provided no PR/MR opened from the prompt is still open. A failed
or paused last task blocks the relaunch until it is resumed or deleted.

Agent containers outlive the server too. Each one is labelled with the task and
step it was spawned for, and every scheduler tick reconciles the labelled
containers against `tasks.json`: a container whose spawn the server never got to
record (it was restarted mid-spawn) is adopted as the task's active attempt, and
a container whose task was deleted, already finished that attempt, never
started, or moved on is removed. On SIGTERM the server lets the in-flight
scheduler tick finish before exiting so the state on disk matches what it did;
a tick can spend a while pulling an image, so give the server up to 25 seconds
to stop (hence `stop_grace_period: 30s` above, which is longer than Docker's
10 second default).

## Restarts

When a container restarts — a host reboot, a `docker restart`, or a restart policy
firing after a crash — the writable layer survives, so `/workspace` and
`/root/.claude` (or `/root/.gemini`) still hold the previous run's work and conversation. The
entrypoint hands the session launch to `docker/start-agent-session.sh`, which
checks for a Claude Code transcript in `/root/.claude/projects/-workspace` and,
if one exists, starts the session with `claude --continue` plus a prompt telling
the agent that the container restarted and to carry on from where it left off.
The original `CRC_INITIAL_PROMPT` is only replayed on the container's first
start, so a restart never re-runs a task from scratch against a half-finished
workspace.

If the instance status recorded in `/run/crc-instance-status.json` says the
previous task had already finished, the session is reopened with a bare
`claude --continue` instead. The conversation is still there to read in the web
terminal, but the agent is not prompted, so a host reboot does not wake every
completed container back up.

An Antigravity container follows the same three paths. `CRC_AGENT` tells the
launcher which harness to start; it looks for a `/workspace` entry in
`~/.gemini/antigravity-cli/cache/last_conversations.json` rather than relying on
`agy --continue`, which silently starts a fresh conversation when there is
nothing to resume, and seeds the session with
`agy --dangerously-skip-permissions [--continue] --prompt-interactive "<prompt>"`.

The resume prompt is exported as `CRC_RESUME_PROMPT` so the task-description hook
can ignore it and keep showing the real task in the UI.

Docker only restarts containers automatically after a daemon restart when their
restart policy is `always` or `unless-stopped`; set
`docker.restart_policy.name` to `unless-stopped` for reliable comeback after a
reboot. Recreating a container (delete and re-create, or an image upgrade) still
starts from scratch — nothing survives `docker rm`.

## Tasks

The **Tasks** tab shepherds a work item from issue to merged PR/MR without a
human in the loop. A task repeatedly evaluates its PR/MR's forge state every 30
seconds and spawns exactly the agent the current state calls for:

1. No PR/MR yet → an **implement** agent (its deliverable is an open PR/MR; if
   it finishes without opening one, the task fails rather than retrying).
2. CI failing → a **fix CI** agent; CI in flight → wait, unless the PR/MR is
   already known to need rebasing, in which case the rebase happens eagerly
   instead of waiting for a CI result the rebase would invalidate anyway.
3. Behind the target branch without conflicts → a fast-forward rebase via the
   forge API on GitLab, or a **rebase** agent on GitHub (where the API
   equivalent would create a merge commit; release candidates are the
   exception and do use it, see below). A rebase agent also addresses any
   nits or minor non-blocking suggestions left by earlier reviews, in separate
   commits on top of the rebase.
4. Merge conflicts → a **rebase** agent, which likewise folds in any review
   nits.
5. Head commit changed since the last review → a **review** agent, then an
   **address comments** agent while unresolved threads remain. A moved head is
   only re-reviewed when the PR/MR's diff actually changed with it, so a clean
   rebase (server-side or agent-driven) carries the reviewed state forward
   instead of burning another review. A rebase agent that also fixed nits does
   change the diff, so it legitimately triggers a fresh review.
6. Green, reviewed, and comment-free → the task waits for a human approval
   (approvals from the bot's own forge account are ignored). The approval makes
   it a **release candidate**. Release candidates are held as a chain and
   merged together via the forge API, no sooner than 15 minutes after the
   latest approval in the chain (see below).

An approval does not have to wait for step 6. A separate **approval poll**
runs every 30 seconds alongside the task loop and looks only at the approval
state of every task's open PR/MR, whatever the task is doing: waiting on CI,
running an agent, not yet reviewed, paused or failed. A PR/MR approved early
becomes a release candidate straight away, and the pipeline above carries on
with whatever the task still needs. The poll only ever records approvals; it
never withdraws one and never changes a task's phase, except that it fails an
idle task whose approved PR/MR comes from a fork.

### Configuration templates

Each task picks a configuration for every step. The **Configuration** dropdown
in the New Task dialog (and in each quick-prompt's editor) offers:

- one **built-in** template per configuration in the config file, which uses
  that configuration for every step. Built-ins are derived from the config file,
  so they appear and disappear with its configurations and cannot be edited or
  deleted;
- your own **templates**, created on the **Templates** tab, each a name and a
  configuration for every one of the six steps. Template names must be unique,
  ignoring case, and may not match a configuration name;
- **Custom (one-off)…**, a base configuration with optional per-step overrides
  that is used for this task only. Switching to it from a template starts from
  that template's mapping.

A task stores the resolved per-step mapping when it is created, so editing or
deleting a template never changes tasks that already exist. Creating a task
from a user template that names a configuration since removed from the config
file is refused with the step and configuration that are missing.

### Release candidates

Every task that has been approved at least once joins its repository's
release-candidate stack, in the order the approvals were seen (tasks approved
in the same tick go in oldest-task-first). The stack is kept as a chain on the
forge rather than as independent PRs/MRs:

- The bottom task targets the main branch. Every other task's PR/MR is
  retargeted onto the source branch of the task below it and brought up to
  date with it, so each diff still shows only its own feature and the top
  task's tip contains everything beneath it. The forge does the update
  (GitLab's rebase, GitHub's update-branch) without an agent; a rebase agent is
  only spawned on conflicts. Because the diff is unchanged, the stored approval
  and the reviewed state carry over.
- A task only follows the one below it once that one has settled: no agent
  running, CI green, up to date, reviewed and comment-free. Its own failing CI
  or new review comments are still handled straight away.
- A task that loses its approval (a material change, an unexplained push, or
  **Revoke approval**) keeps its place in the chain.

#### Releasing the chain

Merging each approval on its own moves the main branch once per feature, and
every move makes every other task in the repository rebase and re-run CI. So
the chain is held and its approved front is released as one batch:

- Every tick each member of the chain is given a release state:
  - **releasable**: approved at its current head, green, up to date with the
    task below it, reviewed and comment-free;
  - **awaiting approval**: it has reached the approval stage but has no
    standing approval;
  - **failed** or **paused**: the task's own phase;
  - **blocked**: it is waiting on a task below it that is failed, paused or
    itself blocked, so it cannot move until a human retries, resumes or
    removes that task;
  - **pending**: anything else — an agent running or spawning, waiting on CI,
    being rebased or retargeted, or waiting on a task below that is itself
    still moving.

  Every state but pending is *terminal*: the member will not change without a
  human.
- The **to-be-released slice** is the longest run of releasable members
  counted from the bottom of the chain. It stops at the first member that is
  not releasable, so nothing unapproved, failed or still moving is ever merged
  underneath an approved feature, and a member above that point is never
  released early however ready it is on its own.
- Each task has a **15 minute cooldown** from the moment CRC recorded its
  approval. The time is kept when the approval follows the PR/MR to a new head
  (a non-material change, a forge rebase, a restack); only a fresh approval
  after a cancellation restarts it.
- The slice is released automatically when, in the same tick, it is not
  empty, *every* member of the chain is in a terminal state, and every member
  of the slice is past its cooldown. A member anywhere in the chain that is
  still pending holds the release, so the batch is as large as it can be; a
  member that is awaiting approval, failed, paused or blocked does not hold
  it, it only marks where the slice ends. The cooldown of a member outside
  the slice is not waited for.
- **Release immediately** on the Tasks page releases the current slice
  straight away, without waiting for the cooldown or for the pending members
  to settle. It never widens the slice, and it is refused when the slice is
  empty or a release is already in progress.
- Then the slice is released in one go. Only the bottom task ever
  merges, and only into the main branch: CRC never merges a task into its
  parent's branch. After each merge the next task is retargeted to the main
  branch and, if it was green on top of the content that just merged and the
  main branch's tip is still the commit that merge produced, it merges too
  without rebasing or waiting for CI again, and so on up the slice within the
  same tick. Forges recompute mergeability asynchronously after a retarget,
  so when one has not finished the release simply continues on the following
  ticks.
- "The content that just merged" is judged by **git tree, not by commit**.
  A squash merge (or a rebase merge) puts a new commit on the main branch
  that shares no history with the tasks stacked above it, but whose files are
  exactly those of the branch that merged. So the next task keeps its
  shortcut when the head it was verified on has the same tree as the head
  that merged, and the commit the merge produced has that tree too: the
  task's own tree is then exactly "main plus its change", which is what CI
  already passed on and what was reviewed. The same rule applies to the task
  itself: a head that differs from the verified one only by commit (a rebase
  or restack that changed no file) still merges without a CI wait.
- With `merge_method: "squash"` on GitHub, a task in the release that the
  forge will not merge as it stands (it reports conflicts with the squashed
  commit, or it refused the merge while the forge reports the branch as
  behind the main branch) is **restacked by CRC itself**: one new commit carrying the task's
  verified tree, parented on the main branch's tip, is force-pushed to its
  branch. Nothing about its content changes, so its review and approval carry
  over to the new head and it merges without an agent, a rebase or a CI wait.
  This is done at most once per task; if the forge refuses the restacked head
  as well (typically because branch protection requires status checks on
  it), the task waits for CI like any other. The task's commits are collapsed
  into one, which is why this is only done when the merge squashes them
  anyway. GitLab has no API to create a commit from an existing tree, so
  there a conflicting task still gets the restack agent, but merges without a
  CI wait afterwards when the agent's result has the verified tree.
- A refused merge of a task that neither conflicts nor is behind (a forge
  error, a rate limit, a failing required check) is not restacked: the merge
  is retried at the same head on the next tick, and a second refusal drops the
  shortcut.
- The members above the slice stay in the chain. Once the slice has landed
  the new bottom is retargeted to the main branch and they form the next
  batch. A failed or paused member left at the bottom is not touched until it
  is retried, resumed or removed, and the members above it stay blocked.
- A release in progress is stored on its members, so it survives a server
  restart. Its members have already passed the cooldown and terminal-state
  gates and are not held by them again. If anything else landed on the main branch
  in between, or the forge refuses a merge that CRC cannot or could not fix
  by restacking, the member is brought up to date with the main branch and
  waits for CI once before merging.
- While a release is in progress, **no other task in the repository is
  rebased**: tasks outside the chain, and tasks approved after the release
  started, wait and rebase once after the last member has landed instead of
  after every merge. Their CI fixes, reviews and comment handling carry on.
  Tasks approved meanwhile join the chain above the release and form the next
  batch.
- A release is abandoned if one of its remaining members fails, is paused or
  loses its approval. The remaining members go back to being an ordinary held
  chain, the other tasks are free to rebase again, and the usual rule then
  decides the next slice: the members below the one that dropped out.

**Remove from release** on a task card or the task view takes a task out of
the stack: its approval is withdrawn, its PR/MR is retargeted to the main
branch, and it re-enters at the top of the stack if it is approved again.
Removing or deleting a task leaves its commits in the branches above it (and
the commits of the tasks below in its own branch), so those tasks each get a
rebase agent told which branches' commits to drop. On GitLab with
`merge_method: "squash"` the same restack is required of the remaining stack
after each merge that could not be followed by an immediate landing, because
GitLab's server-side rebase cannot drop the parent's un-squashed commits. On
GitHub a squash merge only records which branches' commits to drop: a member
that merges main in cleanly is still brought up to date by the forge without
an agent, and the restack prompt is used only when an agent is needed anyway
(the member conflicts, or the forge's update failed or timed out). A member of
a release in progress does not act on either until it is the bottom of the
chain, where it usually lands, or is restacked by CRC, without an agent.

The Tasks page has a repository filter (kept in the URL as `?repo=`). With a
repository selected the page is split in two: **Release candidates** on top
(the chain, bottom task first) and **Other tasks** below. A dividing line in
the chain marks the threshold: the members above it are the to-be-released
slice, the members below it are held. When nothing is releasable the line
sits above the first task. A status line says what the slice is waiting for
(which members have yet to settle, the time its cooldown ends, that nothing
is releasable, or that it is releasing), next to the **Release immediately**
button. A member that is blocked or not yet settled says so on its card. In every
view a task in the chain carries a small checkmark next to its title: solid
green while its approval stands, outlined amber once a material change means
it needs approving again.

PRs/MRs from forks cannot be stacked; approving one fails the task so it can
be merged by hand.

### Attaching to an existing PR/MR

The New Task modal's **From open PR/MR** mode lists the repository's open
PRs/MRs that mention an open issue (by its URL, or by a same-repository `#N`
reference in the title or description) and are not already held by a live
task. Attaching to one creates a task already linked to both the issue and the
PR/MR, so it skips the issue and implement steps and goes straight into the
loop above from step 2. When a PR/MR mentions several issues you pick which one
the task tracks. PRs/MRs from forks, or whose description is empty or a stdin
placeholder, are listed but cannot be attached. Any human approval already on
the PR/MR counts as usual. A failed task cannot be resumed while another live
task holds its PR/MR.

### Watched repositories

The Watched page lists repositories to watch, each with its own configuration.
Every scheduler tick looks for open PRs/MRs in a watched repository that no
task holds, and starts a task for each one from step 2 of the loop above. Such
a task has no issue: it goes straight to merged once its PR/MR merges, and an
empty description does not fail it. PRs/MRs that were already open when the
watch was added are ignored, as are those from forks. Drafts, and PRs/MRs opened
from the Containers tab, are treated like any other. Each PR/MR gets at most one
task while it stays open, so deleting that task does not start another. Pausing
a watch postpones it: whatever opened in the meantime gets a task once it is
unpaused.

A PR/MR that a task's own implement agent has just opened must not get a second
task, so CRC looks up the agent's PR/MR on every tick while it runs, and a watch
holds a new PR/MR back (listed as **Waiting** on the page) until:

- it has been open for at least 90 seconds;
- no running agent that could have opened it has it, or its source branch,
  checked out, and every such agent could be asked;
- it mentions no issue whose task has yet to open a PR/MR, including a failed
  task: resume or delete that task to release it;
- no task in the repository is about to spawn its first agent.

A PR/MR found while the agent is still running is only a provisional link, since
the agent may just have checked it out. The task keeps whichever PR/MR the agent
finishes on, and none if it finishes on none. If its container is lost or
discarded first, the task keeps the link only if the PR/MR mentions its issue;
otherwise it drops the link and leaves the PR/MR to the watch.

### Approvals stored in CRC

Once CRC sees a human approval (in the task loop or in the approval poll) it
stores it on the task together with the time it was first seen, which starts
the release cooldown. Storing it means it survives forges
that reset approvals on push (e.g. GitLab's "Reset approvals on push" after a
rebase). Every agent that pushes code (implement, rebase, fix CI, address
comments) must write `true` or `false` to `/run/crc-is-material` before it
finishes; an agent that leaves it unwritten is held like any other missing
deliverable. Anything else in the file makes the container's code-status
request fail, so the task records an error on every tick and fails after
`MAX_CONSECUTIVE_ERRORS`. The stored approval then follows the PR/MR's head:

- `true` (a material change) cancels it, and the task waits for a fresh human
  approval.
- `false` lets it carry over to exactly the head the agent pushed, and a rebase
  via the forge API lets it carry over to the head the forge reports once that
  rebase lands, but only if the agent or rebase started from a head the
  approval covers. If the head had already moved, or moves again afterwards,
  the diff check below decides.
- While the forge still shows a human approval, CRC follows it, as before (so
  on GitHub without "Dismiss stale pull request approvals" an outside push is
  released on the existing approval, without restarting its cooldown). Once the forge has dropped it, any other
  head change keeps the stored approval only if the diff is identical to the
  approved one; an unexplained push with a different diff cancels it. A human
  withdrawing their approval on the forge, without the head moving, cancels it
  too.

A stored approval only replaces the final human-approval gate: CI, rebasing,
review, and unresolved threads still gate the merge. When it carries over to a
head the forge no longer shows as approved, the server re-approves the PR/MR
at that head with the merge token before queueing it for release, so the merge token's account
must be allowed to approve it (and must not be the author if the project
forbids self-approval). The task view shows the stored approval with a
**Revoke approval** button, and each attempt's material / not-material report.

Because the merge token's account counts as human, CRC's own re-approval would
otherwise look like a fresh human approval on the next tick. So whenever CRC
cancels a stored approval (a material change, an unexplained push, or **Revoke
approval**) it also withdraws every approval the merge token's account holds on
the PR/MR: GitLab's `unapprove`, or dismissing those reviews on GitHub (which
needs the merge token's account to be allowed to dismiss reviews). If your own
PAT is the merge token, this withdraws your own approval too. CRC also records
when it cancelled, and from then on only counts forge approvals given after
that moment, so approvals from other accounts that the forge keeps (GitHub
without "Dismiss stale pull request approvals", GitLab without "Reset
approvals on push") cannot re-record it. On GitLab this relies on the
approvals API reporting `approved_at`; CRC fails the request if it doesn't.
The cancellation time comes from the CRC server's clock and the approval time
from the forge's, so clock skew matters only for an approval given within a few
seconds of a cancellation; a fast CRC clock just ignores it, and a slow one may
count an approval given just before the cancellation.
On GitLab, a human who is still listed as an approver after a cancellation
(because "Reset approvals on push" is off) has to revoke their approval and
approve again, so that their `approved_at` falls after the cancellation.

Two narrow races remain. CRC treats the head it saw when it decided to spawn an
agent as the head the agent started from, so an outside push that lands
between that decision and the agent's clone is carried over with the agent's
`false`. And the first new head the forge reports after a forge rebase is
treated as the rebase's result, whoever pushed it.
The stored approval is cleared once the PR/MR merges.

### Merge token

Agents get `GITHUB_TOKEN` / `GITLAB_TOKEN`, which should not be able to merge
into the default branch. The server merges approved PRs/MRs with a separate,
privileged token instead:

- `GITHUB_MERGE_TOKEN` — a fine-grained PAT with `Contents: write` and
  `Pull requests: write`. If the target branch is protected, the token's account
  must be allowed to bypass the protection or be on the merge allowlist.
- `GITLAB_MERGE_TOKEN` — a token with the `api` scope whose account has
  Maintainer access or is "allowed to merge" on the protected branch.

The merge token is used only for the approve, unapprove and merge calls and is never
passed to agent containers; the server refuses to create a container whose `env` would carry
it. Every other forge call, including the fast-forward rebase, uses the agent
token. Approvals are attributed against the agent token's account, so approvals
made by the merge token's account (e.g. your own PAT) still count as human.

A merge token equal to its agent token is rejected at startup. If a merge token
is unset the server warns and merges with the agent token, which fails under
branch protection; merge errors name the token that was used.

Each step runs under a per-step configuration chosen at task creation. An agent
counts as done only once its container reports `finished` on two consecutive
ticks with an unchanged HEAD; anything else — including `awaiting-background` —
leaves it running. When an agent finishes with its deliverable in place, its
container's log tail and PR/MR link are captured, the container is removed, and
the task settles for one tick before deciding again.
The task detail page shows the full attempt timeline with the captured logs.

Before a finished implement agent's container is removed, the scheduler asks the
forge which issues the new PR/MR will close on merge (GitLab's `closes_issues`,
GitHub's `closingIssuesReferences`) and types one follow-up message into the
agent's session saying whether the task's work item is among them. Closing
keywords match even when negated ("does not close #12" closes #12), so this lets
the agent redraft a description that closes an issue it meant to leave open, or
leaves open one it meant to close. The notice is sent once per implement attempt;
the attempt then has to settle again (two `finished` ticks with an unchanged
HEAD) before it completes, and the timeline shows what the agent was told.

Safety rails: fix-CI and rebase each spawn at most 3 times, an implement agent
that ends without opening a PR/MR is never retried automatically, and a task
spawns at most 12 agents in total before failing; a stalled attempt is poked
every 30 minutes, where stalled means it is not `waiting` or `finished` and none
of its start, resume, last poke or `lastActivityAt` heartbeat is less than 30
minutes old (this covers `awaiting-background` agents, silently hung `working`
agents, and unreachable metadata servers); an attempt is held once 24 hours have
passed since it started or was resumed, however often it has been poked; an
agent reporting `waiting` is never poked or held, so an agent parked on a
question survives until someone answers; repeated errors (forge errors, or five
back-to-back poke failures) fail the task; paused tasks are never evaluated; and
each work item can have only one live task.

When an attempt is still unfinished after 24 hours, finishes without its
deliverable (an implement agent that never opened a PR/MR, or an issue-creating
agent that never reported an issue URL), or its task fails on repeated errors,
the task fails but the agent container is **held** rather than removed: it stays
the task's active container, its log tail is captured, and the attempt shows as
*Held* with a Terminal link so you can inspect the agent or prompt it to
continue by hand. A held task offers two retries: **Retry with same agent** puts
the container back under the scheduler's watch with a fresh 24-hour window and a
30-minute grace period before its next poke (if the agent has since opened its
PR/MR the task advances), and **Discard & retry** removes the container and
spawns a fresh agent. Held containers keep running and consuming resources until
the task is retried with discard, deleted, or the container is removed by hand
from the Home grid.

## Authentication

Set `CRC_ACCESS_TOKEN` to protect the dashboard, the API, and the per-container
terminals with a shared secret. When it is set, the server requires the token on
every request, including the WebSocket that carries live updates, logs
and terminals. Authenticate a browser by visiting
`https://<host>/?access_token=<token>` once — the server stores an `HttpOnly`
cookie and redirects to a clean URL. Programmatic clients can instead send
`Authorization: Bearer <token>`.

If `CRC_ACCESS_TOKEN` is left unset the server starts with authentication
disabled and logs a warning; only do this on a trusted, isolated network.

A reverse proxy in front of the server must pass WebSocket upgrades for
`/api/realtime` and preserve the `Host` header: a browser connection whose `Origin`
does not match the host is refused.

## Development

The app is written in Rust: `crates/server` (the web server, and the `crc-agent`
program each agent container runs), `crates/client` (the browser client, compiled
to WebAssembly) and `crates/protocol` (what they share).

`rust-toolchain.toml` pins the compiler. Building the client also needs Trunk,
wasm-bindgen, wasm-opt and the Tailwind CLI, and it bundles xterm.js and
the daisyUI Tailwind plugin. One script downloads all of them at pinned versions; run
it again when those versions change:

```
docker/client-build.sh install-tools ~/.local/bin
docker/client-build.sh install-assets
docker/client-build.sh build crates/client/dist
cargo build -p crc-server --bins
```

## Tests

```
cargo test --workspace --exclude crc-ui-tests
cargo run -p crc-ui-tests --example install-browsers -- chromium webkit
cargo test -p crc-ui-tests -- --test-threads 8
```

The first command covers the server, `crc-agent`, the shared logic, the client's own
logic, the container session/restart logic and the agent hooks for both harnesses.
`crc-ui-tests` needs the build above: it drives the client in a real browser against the
real live-update code. Both need `tmux`.

The browser tests run in Chromium unless `CRC_BROWSER=webkit` is set; CI runs both.
WebKit is Safari's engine, but its Linux build has neither iOS's networking nor its
suspension of background pages, so check changes to reconnecting on a real iPhone too.
