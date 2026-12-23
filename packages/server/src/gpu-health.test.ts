import { afterEach, describe, it, mock } from "node:test";
import assert from "node:assert/strict";
import Dockerode from "dockerode";
import { addSSEClient, createContainer, listContainers, removeSSEClient, runHealthChecks } from "./docker.js";
import { buildGpuHealthcheck, gpuHealth, GPU_CHECK_PATH } from "./gpu-health.js";
import type { DockerConfig, ManagedContainer, ResolvedConfigFile, ResolvedEnvironmentConfig } from "./types.js";

const CREATED_AT = "2026-01-01T00:00:00.000Z";
const APP_CONFIG: ResolvedConfigFile = {
  root_domain: "example.test",
  git: { email: "agent@example.test", username: "agent" },
  configurations: [],
};

function configWithDocker(docker: DockerConfig | undefined): ResolvedEnvironmentConfig {
  return {
    name: "gpu",
    agent: "claude",
    oauth: { accessToken: "access", refreshToken: "refresh", expiresAt: 0, scopes: [] },
    docker,
  };
}

function stubContainerCreation(): Dockerode.ContainerCreateOptions[] {
  const requests: Dockerode.ContainerCreateOptions[] = [];
  mock.method(Dockerode.prototype, "createContainer", async (options: Dockerode.ContainerCreateOptions) => {
    requests.push(options);
    return {
      id: "created",
      putArchive: async () => undefined,
      start: async () => undefined,
      inspect: async () => ({
        Id: "created",
        Created: CREATED_AT,
        Config: { Labels: options.Labels },
        State: { Running: true, Status: "running", Health: options.Healthcheck && { Status: "starting" } },
      }),
    };
  });
  return requests;
}

function stubRunningContainer(id: string, state: { status: string; dockerHealth: string | undefined }): void {
  const name = `crc-${id}`;
  mock.method(Dockerode.prototype, "listContainers", async () => [
    { Id: id, Names: [`/${name}`], Labels: {}, State: state.status, Created: 0, Health: { Status: state.dockerHealth ?? "none" } },
  ]);
  mock.method(Dockerode.prototype, "getContainer", () => ({
    inspect: async () => ({
      Id: id,
      Name: `/${name}`,
      Created: CREATED_AT,
      Config: { Labels: {} },
      State: {
        Running: state.status === "running",
        Status: state.status,
        Health: state.dockerHealth && { Status: state.dockerHealth },
      },
    }),
  }));
}

afterEach(() => {
  mock.restoreAll();
});

describe("buildGpuHealthcheck", () => {
  it("probes every container that is given an NVIDIA GPU", () => {
    for (const device of ["nvidia.com/gpu=all", "nvidia.com/gpu=0"]) {
      assert.deepEqual(buildGpuHealthcheck({ cdi_devices: [device] })?.Test, ["CMD", GPU_CHECK_PATH]);
    }
  });

  it("leaves containers without an NVIDIA GPU unprobed", () => {
    assert.equal(buildGpuHealthcheck(undefined), undefined);
    assert.equal(buildGpuHealthcheck({ binds: ["/a:/b"] }), undefined);
    assert.equal(buildGpuHealthcheck({ cdi_devices: ["amd.com/gpu=all", "example.com/nvidia.com-gpu=0"] }), undefined);
  });
});

describe("gpuHealth", () => {
  it("translates Docker's health status of a running container", () => {
    assert.equal(gpuHealth("running", "starting"), "unknown");
    assert.equal(gpuHealth("running", "healthy"), "healthy");
    assert.equal(gpuHealth("running", "unhealthy"), "unhealthy");
  });

  it("reports no GPU for a container without a healthcheck, running or not", () => {
    for (const status of ["running", "exited"]) {
      assert.equal(gpuHealth(status, undefined), "none");
      assert.equal(gpuHealth(status, "none"), "none");
    }
  });

  it("does not blame the GPU for a stopped container, which Docker marks unhealthy", () => {
    assert.equal(gpuHealth("exited", "unhealthy"), "unknown");
  });

  it("rejects a status Docker does not define", () => {
    assert.throws(() => gpuHealth("running", "sleepy"), /unexpected health status 'sleepy'/);
  });
});

describe("GPU containers", () => {
  it("are created with the CDI device request and the GPU healthcheck", async () => {
    const requests = stubContainerCreation();

    const container = await createContainer(
      APP_CONFIG,
      configWithDocker({ cdi_devices: ["nvidia.com/gpu=all"] }),
      "example/repo",
      "github",
      { pullImage: false },
    );

    assert.equal(requests.length, 1);
    assert.deepEqual(requests[0].HostConfig?.DeviceRequests, [{ Driver: "cdi", DeviceIDs: ["nvidia.com/gpu=all"] }]);
    assert.deepEqual(requests[0].Healthcheck?.Test, ["CMD", GPU_CHECK_PATH]);
    assert.equal(container.health.gpu, "unknown");
  });

  it("leave containers without a GPU untouched", async () => {
    const requests = stubContainerCreation();

    const container = await createContainer(APP_CONFIG, configWithDocker(undefined), "example/repo", "github", {
      pullImage: false,
    });

    assert.equal(requests[0].HostConfig?.DeviceRequests, undefined);
    assert.equal(requests[0].Healthcheck, undefined);
    assert.equal(container.health.gpu, "none");
  });

  it("are listed with the state of their latest probe", async () => {
    stubRunningContainer("listed", { status: "running", dockerHealth: "unhealthy" });
    assert.equal((await listContainers())[0].health.gpu, "unhealthy");
  });

  it("broadcast an update when the GPU is lost while the agent stays healthy", async () => {
    mock.method(globalThis, "fetch", async () => new Response("", { status: 200 }));
    const updates: ManagedContainer["health"][] = [];
    const res = {
      write: (payload: string) => {
        updates.push((JSON.parse(payload.slice(payload.indexOf("data: ") + 6)) as ManagedContainer).health);
      },
    };
    addSSEClient({ id: "gpu-test", res: res as unknown as import("express").Response });

    try {
      for (const dockerHealth of ["healthy", "healthy", "unhealthy"]) {
        stubRunningContainer("lost-gpu", { status: "running", dockerHealth });
        await runHealthChecks();
      }
    } finally {
      removeSSEClient("gpu-test");
    }

    assert.deepEqual(updates, [
      { container: "running", agent: "healthy", gpu: "healthy" },
      { container: "running", agent: "healthy", gpu: "unhealthy" },
    ]);
  });
});
