import { ApiFailure } from "../api/client";
import type { Sandbox } from "../api/generated/Sandbox";
import type { SandboxReach } from "../api/generated/SandboxReach";
import { describe } from "../errors";
import { amount } from "../format";
import { t } from "../i18n";
import { sizes, type Size } from "./choices";

export const oneDecimal = (n: number) => Math.round(n * 10) / 10;
export const inGb = (mib: number) => oneDecimal(mib / 1024);

const EXPLAINED = new Set([
  "sandboxes-off", "sandboxes-unavailable", "too-many", "storage-limit", "storage-short", "memory-limit",
  "memory-short", "cpus-limit", "disk-limit", "home-not-allowed", "busy", "no-virtualization", "image-missing",
  "image-damaged", "network-changed", "start-failed", "not-running", "terminals-limit", "too-many-calls",
  "key-invalid", "key-weak", "too-many-keys",
]);

/** Why the server didn't do something with a sandbox. */
export function explain(error: unknown): string {
  return error instanceof ApiFailure && EXPLAINED.has(error.code) ? t(`sandbox-error-${error.code}`) : describe(error);
}

/** The agent that made it. Nothing for a person. */
export const maker = (s: Sandbox) => (s.owner === null ? "" : (s.agent ?? t("sandbox-agent-gone")));

/** Set up by a newer version of the server, before going back to this one. */
const newer = (s: Sandbox) => s.problem === "record-newer";
/** Why a sandbox can only be deleted. */
export const damage = (s: Sandbox) => t(newer(s) ? "sandbox-newer-hint" : "sandbox-damaged-hint");

/** More than a twentieth of one processor counts as work, as it does for stopping. */
export function doing(s: Sandbox): string {
  if (newer(s)) return t("sandbox-state-newer");
  if (s.phase !== "running") return t(`sandbox-state-${s.phase}`);
  return t(s.load && s.load.cpuPercent * s.cpus > 5 ? "sandbox-state-working" : "sandbox-state-idle");
}

export const sizeText = (size: Pick<Size, "cpus" | "memoryMib">) =>
  t("sandbox-size-text", { cpus: size.cpus, gb: inGb(size.memoryMib) });

const ALL_SIZES = sizes({ maxCpus: 16, maxMemoryMib: 1 << 30 });

export function sizeName(size: Pick<Size, "cpus" | "memoryMib">): string {
  const known = ALL_SIZES.find((s) => s.cpus === size.cpus && s.memoryMib === size.memoryMib);
  return t(`sandbox-size-${known?.name ?? "own"}`);
}

export const reachOptions = (homeAllowed: boolean, now?: SandboxReach) =>
  (["internet", "nothing", "internetAndHome"] as const)
    .filter((r) => r !== "internetAndHome" || homeAllowed || now === r)
    .map((r) => ({ value: r as string, label: t(`sandbox-reach-${r}`) }));

export const minutes = (n: number) => (n >= 60 && n % 60 === 0 ? amount(n / 60, "hour") : amount(n, "minute"));
/** With 0 days, one is still kept for an hour. */
export const days = (n: number) => (n === 0 ? amount(1, "hour") : amount(n, "day"));
