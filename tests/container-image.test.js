const { test, describe } = require("node:test");
const assert = require("node:assert/strict");
const { execFileSync, spawn } = require("node:child_process");
const { once } = require("node:events");
const { readFileSync } = require("node:fs");
const path = require("node:path");

const repoRoot = path.join(__dirname, "..");
const dockerfile = readFileSync(path.join(repoRoot, "docker", "Dockerfile.env"), "utf-8");
const entrypoint = readFileSync(path.join(repoRoot, "docker", "entrypoint.sh"), "utf-8");
const workflow = readFileSync(path.join(repoRoot, ".github", "workflows", "build.yml"), "utf-8");
const imageInputs = [...new Set([...dockerfile.matchAll(/^ARG ([A-Z0-9_]+)/gm)].map((match) => match[1]))];
const recordedInputs = imageInputs.filter((arg) => arg !== "ANTIGRAVITY_CLI_SHA512");

function copyDestination(source) {
  const line = dockerfile
    .split("\n")
    .find((candidate) => candidate.startsWith("COPY ") && candidate.includes(source));
  assert.ok(line, `Dockerfile.env does not COPY ${source}`);
  return line.trim().split(/\s+/).pop();
}

describe("env container wiring", () => {
  test("the base image follows the latest build-box", () => {
    assert.match(dockerfile, /^ARG BUILD_BOX_DIGEST\nFROM ghcr\.io\/joeoc2001\/build-box@\$\{BUILD_BOX_DIGEST:\?\}\n/);
    assert.match(workflow, /BUILD_BOX_DIGEST=\$\(docker buildx imagetools inspect ghcr\.io\/joeoc2001\/build-box:latest /);
  });

  test("the Dockerfile pins no input and refuses to build without one", () => {
    assert.deepEqual(dockerfile.match(/^ARG [A-Z0-9_]+=.*$/gm), null);
    for (const arg of imageInputs) {
      assert.ok(dockerfile.includes(`\${${arg}:?}`), `Dockerfile.env builds without ${arg}`);
    }
  });

  test("the build workflow resolves every input and passes it to the env image build", () => {
    for (const arg of imageInputs) {
      assert.ok(workflow.includes(`echo "${arg}=`), `build.yml does not resolve ${arg}`);
      assert.ok(workflow.includes(`${arg}=\${{ env.${arg} }}`), `build.yml does not pass ${arg} as a build arg`);
    }
  });

  test("entrypoint.sh is valid bash", () => {
    execFileSync("bash", ["-n", path.join(repoRoot, "docker", "entrypoint.sh")]);
  });

  test("the session script is installed at the path the entrypoint invokes", () => {
    const installedPath = copyDestination("docker/start-agent-session.sh");

    assert.ok(
      entrypoint.includes(`${installedPath} "$AGENT_SESSION"`),
      `entrypoint.sh does not invoke ${installedPath}`,
    );
  });

  test("the installed session script is made executable", () => {
    const installedPath = copyDestination("docker/start-agent-session.sh");

    assert.match(dockerfile, new RegExp(`RUN chmod \\+x [^\\n]*${installedPath}`));
  });

  test("the GPU check is installed, executable, at the path the server's healthcheck runs", () => {
    const installedPath = copyDestination("docker/check-gpu.sh");
    const serverSource = readFileSync(path.join(repoRoot, "packages", "server", "src", "gpu-health.ts"), "utf-8");

    assert.ok(serverSource.includes(`GPU_CHECK_PATH = "${installedPath}"`), `the server does not run ${installedPath}`);
    assert.match(dockerfile, new RegExp(`RUN chmod \\+x [^\\n]*${installedPath}`));
  });

  test("the image provides vulkaninfo for the GPU check", () => {
    assert.match(dockerfile, /apt-get install -y --no-install-recommends [^\n]*\bvulkan-tools\b/);
  });

  test("the agent memory is installed as both Claude Code's and Antigravity's user memory", () => {
    const destinations = dockerfile
      .split("\n")
      .filter((line) => line.startsWith("COPY docker/agent-memory.md "))
      .map((line) => line.trim().split(/\s+/).pop());

    assert.deepEqual(destinations, ["/root/.claude/CLAUDE.md", "/root/.gemini/GEMINI.md"]);
  });

  test("the agent memory names no single agent", () => {
    const memory = readFileSync(path.join(repoRoot, "docker", "agent-memory.md"), "utf-8");

    assert.match(memory, /^# Agent memory\n/);
    assert.doesNotMatch(memory, /Claude|Antigravity|Gemini/);
  });

  test("the Antigravity CLI is installed as agy from a pinned, checksum-verified release", () => {
    assert.match(dockerfile, /ARG ANTIGRAVITY_CLI_URL\nARG ANTIGRAVITY_CLI_SHA512\n/);
    assert.match(dockerfile, /curl -fsSL -o \/tmp\/antigravity-cli\.tar\.gz "\$\{ANTIGRAVITY_CLI_URL:\?\}"/);
    assert.match(dockerfile, /echo "\$\{ANTIGRAVITY_CLI_SHA512:\?\}  \/tmp\/antigravity-cli\.tar\.gz" \| sha512sum -c -/);
    assert.match(dockerfile, /install -m 0755 \/tmp\/antigravity \/usr\/local\/bin\/agy/);
  });

  test("the image is the only source of the Antigravity CLI version", () => {
    assert.match(dockerfile, /^ENV AGY_CLI_DISABLE_AUTO_UPDATE=1$/m);
  });

  test("the build workflow takes the Antigravity release from its manifest", () => {
    for (const arg of ["ANTIGRAVITY_CLI_URL", "ANTIGRAVITY_CLI_SHA512"]) {
      assert.ok(workflow.includes(`echo "${arg}=$(jq -er `), `build.yml does not resolve ${arg}`);
    }
  });

  test("every version input except the checksum is recorded as an image label", () => {
    const labelBlock = dockerfile.match(/^LABEL (?:.*\\\n)*.*$/m);
    assert.ok(labelBlock, "Dockerfile.env has no LABEL instruction");
    const labelledArgs = [...labelBlock[0].matchAll(/="\$\{([A-Z0-9_]+)\}"/g)].map((match) => match[1]).sort();

    assert.deepEqual(labelledArgs, [...recordedInputs].sort());
  });

  test("the build workflow writes every resolved env tool version to the job summary", () => {
    const summaryStep = workflow.match(/- name: Record resolved env tool versions\n[\s\S]*?GITHUB_STEP_SUMMARY/);
    assert.ok(summaryStep, "build.yml does not record the resolved versions");

    for (const arg of recordedInputs) {
      assert.ok(summaryStep[0].includes(`\${${arg}}`), `the job summary omits ${arg}`);
      assert.ok(workflow.indexOf(`echo "${arg}=`) < summaryStep.index, `${arg} is resolved after the summary is written`);
    }
  });

  test("the hook scripts are installed where both harnesses' hook commands look for them", () => {
    assert.equal(copyDestination("agent-hooks/hooks"), "/opt/crc/hooks");
  });

  test("the directories the server injects Antigravity files into exist in the image", () => {
    assert.match(dockerfile, /RUN mkdir -p [^\n]*\/root\/\.gemini\/config[^\n]*\/root\/\.gemini\/antigravity-cli\/cache/);
  });

  test("the entrypoint takes the tmux session name from the server instead of hardcoding it", () => {
    assert.match(entrypoint, /AGENT_SESSION="\$\{CRC_TMUX_SESSION:\?[^}]*\}"/);
    assert.ok(!entrypoint.includes('AGENT_SESSION="crc"'));
  });

  test("the entrypoint refuses to start without a tmux session name", () => {
    const line = entrypoint.split("\n").find((candidate) => candidate.startsWith("AGENT_SESSION="));
    const script = `set -e; ${line}; echo "$AGENT_SESSION"`;
    assert.throws(
      () => execFileSync("bash", ["-c", script], { env: { PATH: process.env.PATH }, stdio: "pipe" }),
      (err) => /CRC_TMUX_SESSION must name/.test(String(err.stderr)),
    );
    assert.equal(execFileSync("bash", ["-c", script], { env: { PATH: process.env.PATH, CRC_TMUX_SESSION: "crc" } }).toString().trim(), "crc");
  });

  test("the image serves no web terminal of its own", () => {
    assert.doesNotMatch(entrypoint, /ttyd/);
    assert.doesNotMatch(dockerfile, /ttyd/i);
  });

  describe("once the session has started", () => {
    const supervision = entrypoint.slice(entrypoint.indexOf('echo "Starting container metadata server..."'));

    function supervise(metadataServer) {
      const script = `set -e\ntsx() { ${metadataServer}; }\n${supervision}`;
      return spawn("bash", ["-c", script], { stdio: ["ignore", "pipe", "pipe"] });
    }

    async function exitOf(child) {
      let stderr = "";
      child.stderr.on("data", (chunk) => (stderr += chunk));
      const [code] = await once(child, "close");
      return { code, stderr };
    }

    test("the metadata server starts only after the agent session", () => {
      assert.ok(entrypoint.indexOf('/opt/crc/start-agent-session.sh "$AGENT_SESSION"') < entrypoint.indexOf("tsx /opt/crc/"));
    });

    test("the container blocks for as long as the metadata server runs, and stops on SIGTERM", async () => {
      const child = supervise("exec sleep 30");
      const exit = exitOf(child);
      const outcome = await Promise.race([exit, new Promise((resolve) => setTimeout(resolve, 500, "still running"))]);
      assert.equal(outcome, "still running");
      child.kill("SIGTERM");
      assert.equal((await exit).code, 143);
    });

    for (const status of [0, 7]) {
      test(`the container fails loudly when the metadata server exits with status ${status}`, async () => {
        const { code, stderr } = await exitOf(supervise(`exit ${status}`));
        assert.equal(code, 1);
        assert.match(stderr, new RegExp(`metadata server exited with status ${status}`));
      });
    }
  });

  test("the app image ships the terminal font at the URL the client loads", () => {
    const appDockerfile = readFileSync(path.join(repoRoot, "docker", "Dockerfile.app"), "utf-8");
    const css = readFileSync(path.join(repoRoot, "packages", "client", "src", "index.css"), "utf-8");
    const [, fontName] = css.match(/url\("\/fonts\/([^"]+)\.woff2"\)/);

    assert.ok(appDockerfile.includes(`woff2_compress /fonts/${fontName}.ttf`));
    assert.match(appDockerfile, /COPY --from=font \/fonts\/ \.\/packages\/client\/public\/fonts\//);
    assert.ok(appDockerfile.includes("${NERD_FONT_VERSION:?}"));
    assert.equal(workflow.match(/NERD_FONT_VERSION=\$\{\{ env\.NERD_FONT_VERSION \}\}/g).length, 2);
  });

  test("the entrypoint no longer launches claude itself", () => {
    assert.ok(!entrypoint.includes("CRC_INITIAL_PROMPT"));
    assert.ok(!/tmux new-session/.test(entrypoint));
  });
});
