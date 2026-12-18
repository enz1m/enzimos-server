import type { VmState } from "../api/generated/VmState";
import { binaryBytes } from "../format";
import { t } from "../i18n";

type Tone = "neutral" | "accent" | "success" | "warning" | "error";

export const stateTone: Record<VmState, Tone> = {
  running: "success",
  paused: "warning",
  shuttingDown: "accent",
  stopped: "neutral",
  crashed: "error",
  unavailable: "error",
};

export const stateLabel = (state: string) => t(`vm-state-${state}`);

/** `4 CPUs · 8 GiB`. */
export const sizeLabel = (vcpus: number, memoryBytes: number) => t("vm-size", { cpus: vcpus, memory: binaryBytes(memoryBytes) });

export const GIB = 1024 * 1024 * 1024;
export const MIB = 1024 * 1024;

/** The power actions offered for a state, most useful first. */
export function actionsFor(state: VmState): string[] {
  switch (state) {
    case "running":
      return ["shutdown", "reboot", "pause", "force-off"];
    case "paused":
      return ["resume", "force-off"];
    case "shuttingDown":
      return ["force-off"];
    case "stopped":
    case "crashed":
      return ["start"];
    default:
      return [];
  }
}

export const actionIcon: Record<string, string> = {
  start: "play",
  shutdown: "power",
  reboot: "refresh-cw",
  pause: "pause",
  resume: "play",
  "force-off": "x",
  reset: "refresh-cw",
};
