import type { CatalogueApp } from "../api/generated/CatalogueApp";
import type { InstalledApp } from "../api/generated/InstalledApp";
import type { HistorySample } from "../api/client";

export type InstalledFilter = "all" | "running" | "updates" | "issues";

export interface EnvRow {
  key: string;
  value: string;
}

export interface OverrideValidation {
  valid: boolean;
  portError: string;
  memoryError: string;
  envErrors: Record<number, string>;
  webPort?: number;
  memoryMb?: number;
  env: Record<string, string>;
}

const RESERVED_PORTS = new Set([22, 53, 80, 139, 443, 445, 2049, 5353, 8443]);
const FORBIDDEN_ENV = new Set([
  "PATH", "LD_PRELOAD", "LD_LIBRARY_PATH", "DOCKER_HOST", "HOME", "USER",
  "UID", "GID", "PUID", "PGID", "AI_TOKEN", "AI_URL",
]);
const ENV_KEY_RE = /^[A-Z][A-Z0-9_]{0,63}$/;

export function filterInstalled(
  installed: InstalledApp[],
  query: string,
  filter: InstalledFilter,
): InstalledApp[] {
  const q = query.trim().toLowerCase();
  return installed.filter((app) => {
    if (filter === "running" && app.status !== "running") return false;
    if (filter === "updates" && !app.update) return false;
    if (filter === "issues" && app.status !== "unhealthy" && app.status !== "stopped") return false;
    if (!q) return true;
    return `${app.name} ${app.id} ${app.version} ${app.dataset}`.toLowerCase().includes(q);
  });
}

export function filterCatalogue(
  catalogue: CatalogueApp[],
  query: string,
  category: string,
  categoryLabel: (c: string) => string = (c) => c,
): CatalogueApp[] {
  const q = query.trim().toLowerCase();
  return catalogue.filter((a) => {
    if (category !== "all" && !a.categories.includes(category)) return false;
    if (!q) return true;
    return `${a.name} ${a.summary} ${a.categories.map(categoryLabel).join(" ")}`
      .toLowerCase()
      .includes(q);
  });
}

const SPOTLIGHT_ORDER = ["immich", "jellyfin", "home-assistant", "paperless-ngx", "open-webui", "navidrome"];

export function featuredApp(
  catalogue: CatalogueApp[],
  installedIds: Set<string>,
): CatalogueApp | null {
  if (!catalogue.length) return null;
  for (const id of SPOTLIGHT_ORDER) {
    const found = catalogue.find((a) => a.id === id && !installedIds.has(a.id));
    if (found) return found;
  }
  for (const id of SPOTLIGHT_ORDER) {
    const found = catalogue.find((a) => a.id === id);
    if (found) return found;
  }
  return catalogue.find((a) => !installedIds.has(a.id)) ?? catalogue[0];
}

export function validateInstallOverrides(opts: {
  webPort?: number;
  memoryMb?: number;
  lanPorts?: string[];
  envRows: EnvRow[];
  usedPorts: number[];
}): OverrideValidation {
  let portError = "";
  const { webPort, memoryMb } = opts;
  if (webPort !== undefined) {
    if (!Number.isInteger(webPort) || webPort < 1024 || webPort > 65535) {
      portError = "Port must be a whole number between 1024 and 65535.";
    } else if (RESERVED_PORTS.has(webPort)) {
      portError = `Port ${webPort} is reserved for system services.`;
    } else if (opts.lanPorts?.some((port) => port.split("/")[0] === String(webPort))) {
      portError = `Port ${webPort} is already mapped by this app.`;
    } else if (opts.usedPorts.includes(webPort)) {
      portError = `Port ${webPort} is already used by another installed app.`;
    }
  }

  let memoryError = "";
  if (memoryMb !== undefined && (!Number.isInteger(memoryMb) || memoryMb < 64 || memoryMb > 65536)) {
    memoryError = "Memory limit must be a whole number between 64 and 65536 MiB.";
  }

  const envErrors: Record<number, string> = {};
  const env: Record<string, string> = {};
  const seen = new Set<string>();
  opts.envRows.forEach((row, idx) => {
    const key = row.key.trim();
    if (!key && !row.value.trim()) return;
    if (!ENV_KEY_RE.test(key)) {
      envErrors[idx] = "Start with A–Z and use up to 64 uppercase letters, digits, or underscores.";
      return;
    }
    if (FORBIDDEN_ENV.has(key)) {
      envErrors[idx] = `${key} cannot be overridden for security reasons.`;
      return;
    }
    if (seen.has(key)) {
      envErrors[idx] = `Duplicate variable ${key}.`;
      return;
    }
    if (seen.size >= 32) {
      envErrors[idx] = "Use at most 32 environment variables.";
      return;
    }
    if (/[\0\r\n]/.test(row.value) || new TextEncoder().encode(row.value).length > 2048) {
      envErrors[idx] = "Use up to 2048 bytes without line breaks or null characters.";
      return;
    }
    seen.add(key);
    env[key] = row.value;
  });

  const valid = !portError && !memoryError && Object.keys(envErrors).length === 0;
  return { valid, portError, memoryError, envErrors, webPort, memoryMb, env };
}

export interface AppMetricSeries {
  cpu: number[];
  ram: number[];
  net: number[];
  disk: number[];
  latestCpu: number | null;
  peakCpu: number | null;
  latestRam: number | null;
  ramLimit: number | null;
  peakRam: number | null;
  latestNet: number | null;
  peakNet: number | null;
  latestDisk: number | null;
  peakDisk: number | null;
}

export function extractAppSeries(samples: HistorySample[]): AppMetricSeries {
  const cpu: number[] = [];
  const ram: number[] = [];
  const net: number[] = [];
  const disk: number[] = [];
  let ramLimit: number | null = null;

  for (const s of samples) {
    if (typeof s["CPU %"] === "number") cpu.push(s["CPU %"]);
    if (typeof s["RAM B"] === "number") ram.push(s["RAM B"]);
    if (typeof s["RAM capacity B"] === "number") ramLimit = s["RAM capacity B"];
    const rx = typeof s["Net RX B"] === "number" ? s["Net RX B"] : null;
    const tx = typeof s["Net TX B"] === "number" ? s["Net TX B"] : null;
    if (rx !== null || tx !== null) net.push((rx ?? 0) + (tx ?? 0));
    const dr = typeof s["Disk Read B"] === "number" ? s["Disk Read B"] : null;
    const dw = typeof s["Disk Write B"] === "number" ? s["Disk Write B"] : null;
    if (dr !== null || dw !== null) disk.push((dr ?? 0) + (dw ?? 0));
  }

  const peak = (arr: number[]) => (arr.length ? Math.max(...arr) : null);
  const last = (arr: number[]) => (arr.length ? arr[arr.length - 1] : null);

  return {
    cpu,
    ram,
    net,
    disk,
    latestCpu: last(cpu),
    peakCpu: peak(cpu),
    latestRam: last(ram),
    ramLimit,
    peakRam: peak(ram),
    latestNet: last(net),
    peakNet: peak(net),
    latestDisk: last(disk),
    peakDisk: peak(disk),
  };
}
