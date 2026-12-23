import type Dockerode from "dockerode";
import type { ContainerHealth, DockerConfig } from "./types.js";

export const GPU_CHECK_PATH = "/opt/crc/check-gpu.sh";
const NVIDIA_GPU_DEVICE_PREFIX = "nvidia.com/gpu=";
const NANOSECONDS_PER_SECOND = 1_000_000_000;

export function buildGpuHealthcheck(dockerConfig: DockerConfig | undefined): Dockerode.HealthConfig | undefined {
  const requestsNvidiaGpu = dockerConfig?.cdi_devices?.some((device) => device.startsWith(NVIDIA_GPU_DEVICE_PREFIX));
  if (!requestsNvidiaGpu) return undefined;

  return {
    Test: ["CMD", GPU_CHECK_PATH],
    StartPeriod: 5 * NANOSECONDS_PER_SECOND,
    StartInterval: 2 * NANOSECONDS_PER_SECOND,
    Interval: 60 * NANOSECONDS_PER_SECOND,
    Timeout: 30 * NANOSECONDS_PER_SECOND,
    Retries: 1,
  };
}

export function gpuHealth(containerStatus: string, dockerHealth: string | undefined): ContainerHealth["gpu"] {
  if (dockerHealth === undefined || dockerHealth === "none") return "none";
  if (containerStatus !== "running" || dockerHealth === "starting") return "unknown";
  if (dockerHealth === "healthy" || dockerHealth === "unhealthy") return dockerHealth;
  throw new Error(`Docker reported an unexpected health status '${dockerHealth}'`);
}
