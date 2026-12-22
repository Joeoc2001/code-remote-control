const { afterEach, beforeEach, describe, test } = require("node:test");
const assert = require("node:assert/strict");
const { spawnSync } = require("node:child_process");
const { chmodSync, mkdtempSync, rmSync, writeFileSync } = require("node:fs");
const { tmpdir } = require("node:os");
const path = require("node:path");

const SCRIPT = path.join(__dirname, "..", "docker", "check-gpu.sh");
const GPU_LISTING = "GPU 0: NVIDIA GeForce RTX 3090 (UUID: GPU-00000000-0000-0000-0000-000000000000)";

function vulkanSummary(...devices) {
  return ["Devices:", "========", ...devices.flatMap(({ name, driverId }, index) => [
    `GPU${index}:`,
    `\tdeviceName         = ${name}`,
    `\tdriverID           = ${driverId}`,
  ])].join("\n");
}

const NVIDIA = { name: "NVIDIA GeForce RTX 3090", driverId: "DRIVER_ID_NVIDIA_PROPRIETARY" };
const LLVMPIPE = { name: "llvmpipe (LLVM 22.1.2, 256 bits)", driverId: "DRIVER_ID_MESA_LLVMPIPE" };

describe("check-gpu.sh", () => {
  let binDir;

  beforeEach(() => {
    binDir = mkdtempSync(path.join(tmpdir(), "crc-check-gpu-"));
  });

  afterEach(() => {
    rmSync(binDir, { recursive: true, force: true });
  });

  function fakeCommand(name, { output, status = 0, prelude = "" }) {
    const file = path.join(binDir, name);
    writeFileSync(file, `#!/bin/bash\n${prelude}\ncat <<'OUTPUT'\n${output}\nOUTPUT\nexit ${status}\n`);
    chmodSync(file, 0o755);
  }

  function checkGpu(env = {}) {
    const result = spawnSync("bash", [SCRIPT], {
      env: { PATH: `${binDir}:/usr/bin:/bin`, ...env },
      encoding: "utf-8",
    });
    return { status: result.status, stdout: result.stdout.trim(), stderr: result.stderr.trim() };
  }

  test("passes and names the GPU when both NVML and Vulkan reach it", () => {
    fakeCommand("nvidia-smi", { output: GPU_LISTING });
    fakeCommand("vulkaninfo", { output: vulkanSummary(LLVMPIPE, NVIDIA) });

    assert.deepEqual(checkGpu(), { status: 0, stdout: GPU_LISTING, stderr: "" });
  });

  test("fails when only the software renderer is available", () => {
    fakeCommand("nvidia-smi", { output: GPU_LISTING });
    fakeCommand("vulkaninfo", { output: vulkanSummary(LLVMPIPE) });

    const { status, stderr } = checkGpu();

    assert.equal(status, 1);
    assert.equal(stderr, "GPU check failed: Vulkan offers no NVIDIA device, only: llvmpipe (LLVM 22.1.2, 256 bits)");
  });

  test("fails with the loader's message when Vulkan has no driver at all", () => {
    fakeCommand("nvidia-smi", { output: GPU_LISTING });
    fakeCommand("vulkaninfo", { output: "vkCreateInstance failed with ERROR_INCOMPATIBLE_DRIVER", status: 1 });

    const { status, stderr } = checkGpu();

    assert.equal(status, 1);
    assert.match(stderr, /^GPU check failed: Vulkan does not work: .*ERROR_INCOMPATIBLE_DRIVER/);
  });

  test("fails with NVML's message when the driver and libraries disagree", () => {
    fakeCommand("nvidia-smi", { output: "Failed to initialize NVML: Driver/library version mismatch", status: 18 });
    fakeCommand("vulkaninfo", { output: vulkanSummary(NVIDIA) });

    const { status, stderr } = checkGpu();

    assert.equal(status, 1);
    assert.match(stderr, /^GPU check failed: nvidia-smi does not work: .*Driver\/library version mismatch/);
  });

  test("fails when nvidia-smi succeeds without listing a GPU", () => {
    fakeCommand("nvidia-smi", { output: "No devices found." });
    fakeCommand("vulkaninfo", { output: vulkanSummary(NVIDIA) });

    const { status, stderr } = checkGpu();

    assert.equal(status, 1);
    assert.match(stderr, /^GPU check failed: nvidia-smi lists no GPU: No devices found\./);
  });

  test("ignores the container's DISPLAY, whose X server may not be running", () => {
    fakeCommand("nvidia-smi", { output: GPU_LISTING });
    fakeCommand("vulkaninfo", {
      prelude: '[ -z "${DISPLAY+set}" ] || { echo "failed to connect to $DISPLAY"; exit 1; }',
      output: vulkanSummary(NVIDIA),
    });

    assert.equal(checkGpu({ DISPLAY: ":99" }).status, 0);
  });
});
