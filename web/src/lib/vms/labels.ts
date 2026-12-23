import type { VmConfig } from "../api/generated/VmConfig";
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

/** What a VM's dialogs are about: its name and what it has now. */
export const vmFacts = (config: VmConfig) => [
  { label: t("vm-plan-vm"), value: config.name },
  { label: t("stat-cpu"), value: t("vm-hw-cpu-value", { count: config.cpu.sockets * config.cpu.cores * config.cpu.threads }) },
  { label: t("stat-memory"), value: binaryBytes(config.memory.maxBytes) },
];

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

/** Translates backend PCI host-use reasons into full localized sentences. */
export function formatHostUse(use: string): string {
  if (use === "shows the server's own screen") return t("pci-host-use-screen");
  const sysDisk = /^holds the system disk \((.+)\)$/.exec(use);
  if (sysDisk) return t("pci-host-use-system-disk", { disk: sysDisk[1] });
  const net = /^carries the server's network \((.+)\)$/.exec(use);
  if (net) return t("pci-host-use-network", { iface: net[1] });
  const storage = /^holds (?:a pool disk|pool disks|storage) \((.+)\)$/.exec(use);
  if (storage) return t("pci-host-use-storage", { disk: storage[1] });
  return t("pci-host-use", { use });
}

/** Translates the backend IOMMU-off explanation when it matches the standard firmware hint. */
export function formatIommuProblem(problem: string | null | undefined): string {
  if (!problem) return "";
  const m = /Turn on ([^.]+) in the server's firmware settings/.exec(problem);
  if (m) return t("devices-sys-iommu-off-hint", { feature: m[1] });
  if (problem.includes("under System devices")) return t("devices-sys-iommu-option-off-hint", { option: t("devices-sys-iommu-option") });
  return problem;
}
