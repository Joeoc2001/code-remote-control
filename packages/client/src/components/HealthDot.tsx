import type { ContainerHealth } from "../types";

interface HealthDotProps {
  health: ContainerHealth;
}

export default function HealthDot({ health }: HealthDotProps) {
  let color: string;
  let label: string | null;

  if (health.container !== "running") {
    color = "bg-rose-400";
    label = "Container offline";
  } else if (health.agent === "unhealthy") {
    color = "bg-amber-400";
    label = "Running · agent unhealthy";
  } else if (health.agent === "unknown") {
    color = "bg-amber-400";
    label = "Running · waiting for the agent";
  } else if (health.gpu === "unhealthy") {
    color = "bg-amber-400";
    label = "Running · GPU unavailable";
  } else if (health.gpu === "unknown") {
    color = "bg-amber-400";
    label = "Running · checking the GPU";
  } else {
    color = "bg-emerald-300";
    label = null;
  }

  const readyTitle = health.gpu === "healthy" ? "Running · agent and GPU ready" : "Running · agent ready";

  return (
    <div className="flex items-center gap-1.5" title={label ?? readyTitle}>
      <span className={`inline-block w-2.5 h-2.5 rounded-full ${color}`} />
      {label && <span className="text-xs text-slate-300">{label}</span>}
    </div>
  );
}
