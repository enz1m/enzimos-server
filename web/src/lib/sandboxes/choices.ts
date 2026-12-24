// What a person can choose for sandboxes, within what the server has.
import type { SandboxesOverview } from "../api/generated/SandboxesOverview";
import type { SandboxLimits } from "../api/generated/SandboxLimits";

export const IDLE_MINUTES = [15, 30, 60, 120, 240, 480];
export const KEEP_DAYS = [1, 3, 7, 14, 30];
export const DISK_GIB = [5, 10, 20, 50, 100, 200];
export const ALL_MEMORY_GIB = [1, 2, 4, 6, 8, 12, 16, 24, 32, 48, 64, 96, 128, 192, 256];
export const ALL_CPUS = [1, 2, 3, 4, 6, 8, 12, 16, 24, 32, 48, 64];
export const ALL_STORAGE_GIB = [10, 20, 50, 100, 200, 500, 1000, 2000];
export const RUNNING = [1, 2, 3, 4, 6, 8, 12, 16];

/** `choices` up to `most`, and the ones in use even when they aren't among them. */
export function upTo(choices: number[], most: number, ...inUse: number[]): number[] {
  const all = new Set([...choices.filter((n) => n <= most), ...inUse]);
  return [...all].sort((a, b) => a - b);
}

/** The largest choice up to `wanted`, or the smallest one. */
export const nearest = (choices: number[], wanted: number) => choices.filter((n) => n <= wanted).at(-1) ?? choices[0];

export type SizeName = "small" | "medium" | "large";
export type Size = { name: SizeName; cpus: number; memoryMib: number };

const SIZES: Size[] = [
  { name: "small", cpus: 2, memoryMib: 2048 },
  { name: "medium", cpus: 2, memoryMib: 4096 },
  { name: "large", cpus: 4, memoryMib: 6144 },
];

/** The sizes this server allows. On a small one, the smallest shrinks to fit. */
export function sizes(limits: Pick<SandboxLimits, "maxCpus" | "maxMemoryMib">): Size[] {
  const fits = SIZES.filter((s) => s.cpus <= limits.maxCpus && s.memoryMib <= limits.maxMemoryMib);
  if (fits.length) return fits;
  const [small] = SIZES;
  return [{ name: "small", cpus: Math.min(small.cpus, limits.maxCpus), memoryMib: Math.min(small.memoryMib, limits.maxMemoryMib) }];
}

/** `limits` with a new number running at once, and the others no longer in its way. */
export function runningAtOnce(limits: SandboxLimits, maxRunning: number): SandboxLimits {
  return {
    ...limits,
    maxRunning,
    maxRunningPerAgent: Math.min(limits.maxRunningPerAgent, maxRunning),
    maxExisting: Math.max(limits.maxExisting, maxRunning),
  };
}

export const validName = (name: string) => /^[a-z0-9]([a-z0-9-]{0,38}[a-z0-9])?$/.test(name);

/** `sandbox`, `sandbox-2` and so on: the first one that isn't taken. */
export function freeName(taken: string[]): string {
  for (let n = 1; ; n++) {
    const name = n === 1 ? "sandbox" : `sandbox-${n}`;
    if (!taken.includes(name)) return name;
  }
}

/** What all sandboxes take now, in GB. */
export function used({ sandboxes }: Pick<SandboxesOverview, "sandboxes">) {
  const sum = (mib: number[]) => mib.reduce((a, b) => a + b, 0) / 1024;
  return {
    memory: sum(sandboxes.map((s) => s.load?.memoryMib ?? 0)),
    storage: sum(sandboxes.map((s) => s.storageMib)),
  };
}

/** `20261222-6e636e5b` is an image of 22 December 2026. */
export function imageDay(version: string): string | undefined {
  const [, year, month, day] = version.match(/^(\d{4})(\d\d)(\d\d)-/) ?? [];
  return year && `${year}-${month}-${day}`;
}
