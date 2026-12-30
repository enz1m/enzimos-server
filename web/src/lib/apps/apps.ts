import type { AppFolder } from "../api/generated/AppFolder";
import type { AppDetails } from "../api/generated/AppDetails";
import type { AppStorage } from "../api/generated/AppStorage";
import type { CatalogueApp } from "../api/generated/CatalogueApp";
import type { Share } from "../api/generated/Share";
import type { HistorySample } from "../api/client";

export type InstalledFilter = "all" | "running" | "updates" | "issues" | "custom";

export interface EnvRow {
  key: string;
  value: string;
}

export type RestartPolicy = "unless-stopped" | "always" | "on-failure" | "no";
export type PortBind = "lan" | "loopback";
export type MountSourceKind = "share" | "external";
export type NetworkModeOverride = "bridge" | "host" | "macvlan" | "vpn-container";

export interface PortMapping {
  hostPort: number;
  containerPort: number;
  protocol: "tcp" | "udp";
  bind: PortBind;
}

export interface ExtraMount {
  sourceKind: MountSourceKind;
  source: string;
  subpath?: string;
  target: string;
  readOnly: boolean;
}

export interface HealthcheckOverride {
  disabled: boolean;
  test?: string[];
  intervalSeconds?: number;
  timeoutSeconds?: number;
  retries?: number;
  startPeriodSeconds?: number;
}

export interface AdvancedConfig {
  env?: Record<string, string>;
  webPort?: number;
  webLoopback?: boolean;
  ports?: PortMapping[];
  extraMounts?: ExtraMount[];
  networkMode?: NetworkModeOverride;
  vpnApp?: string;
  memoryMb?: number;
  cpuMillicores?: number;
  shmMb?: number;
  pidsLimit?: number;
  restartPolicy?: RestartPolicy;
  uid?: number;
  gid?: number;
  nvidiaGpu?: boolean;
  extraDevices?: string[];
  extraCapabilities?: string[];
  labels?: Record<string, string>;
  healthcheck?: HealthcheckOverride;
  image?: string;
  command?: string[];
  extraArgs?: string[];
}

export interface AdvancedDraft {
  envRows: EnvRow[];
  webPort: number | null;
  webLoopback: "default" | "loopback" | "lan";
  ports: { hostPort: string; containerPort: string; protocol: "tcp" | "udp"; bind: PortBind }[];
  extraMounts: { sourceKind: MountSourceKind; source: string; subpath: string; target: string; readOnly: boolean }[];
  networkMode: "" | NetworkModeOverride;
  vpnApp: string;
  memoryMb: number | null;
  cpus: string;
  shmMb: number | null;
  pidsLimit: number | null;
  restartPolicy: "" | RestartPolicy;
  uid: number | null;
  gid: number | null;
  nvidiaGpu: boolean;
  extraDevices: string[];
  extraCapabilities: string[];
  labelRows: EnvRow[];
  healthMode: "default" | "custom" | "disabled";
  healthTest: string;
  healthInterval: number | null;
  healthTimeout: number | null;
  healthRetries: number | null;
  healthStartPeriod: number | null;
  image: string;
  imagePinned: string;
  command: string;
  extraArgs: string;
}

export const MEDIA_PRESETS = [
  { id: "movies", labelKey: "apps-media-movies", target: "/movies" },
  { id: "tv", labelKey: "apps-media-tv", target: "/tv" },
  { id: "music", labelKey: "apps-media-music", target: "/music" },
  { id: "downloads", labelKey: "apps-media-downloads", target: "/downloads" },
  { id: "photos", labelKey: "apps-media-photos", target: "/photos" },
] as const;

export function claimedTemplateMountTargets(
  details: Pick<AppDetails, "templateMounts" | "permissions"> | null | undefined,
): Set<string> {
  const claimed = new Set<string>();
  if (!details) return claimed;
  for (const target of details.templateMounts ?? []) {
    const clean = target.trim().replace(/\/+$/, "");
    if (clean) claimed.add(clean);
  }
  for (const slot of details.permissions?.storage ?? []) {
    const role = (slot.suggestedShare || slot.key || "").trim().toLowerCase();
    const match = MEDIA_PRESETS.find((p) => p.id === role);
    if (match) claimed.add(match.target);
  }
  return claimed;
}

export function availableMediaPresets(
  details: Pick<AppDetails, "templateMounts" | "permissions"> | null | undefined,
): ReadonlyArray<(typeof MEDIA_PRESETS)[number]> {
  const claimed = claimedTemplateMountTargets(details);
  return MEDIA_PRESETS.filter((p) => !claimed.has(p.target));
}

export const ALLOWED_CAPABILITIES = [
  "CHOWN",
  "DAC_OVERRIDE",
  "FOWNER",
  "FSETID",
  "KILL",
  "NET_BIND_SERVICE",
  "SETGID",
  "SETUID",
] as const;

export function emptyAdvancedDraft(): AdvancedDraft {
  return {
    envRows: [],
    webPort: null,
    webLoopback: "default",
    ports: [],
    extraMounts: [],
    networkMode: "",
    vpnApp: "",
    memoryMb: null,
    cpus: "",
    shmMb: null,
    pidsLimit: null,
    restartPolicy: "",
    uid: null,
    gid: null,
    nvidiaGpu: false,
    extraDevices: [],
    extraCapabilities: [],
    labelRows: [],
    healthMode: "default",
    healthTest: "",
    healthInterval: null,
    healthTimeout: null,
    healthRetries: null,
    healthStartPeriod: null,
    image: "",
    imagePinned: "",
    command: "",
    extraArgs: "",
  };
}

/** An image without the digest behind its tag. An image named only by its digest stays whole. */
export function imageTag(image: string): string {
  return image.replace(/(:[\w.-]+)@sha256:[0-9a-f]{64}$/, "$1");
}

export function advancedConfigToDraft(cfg?: Record<string, unknown> | null): AdvancedDraft {
  const d = emptyAdvancedDraft();
  if (!cfg) return d;
  const a = cfg as AdvancedConfig;
  if (a.env) d.envRows = Object.entries(a.env).map(([key, value]) => ({ key, value }));
  if (typeof a.webPort === "number") d.webPort = a.webPort;
  if (typeof a.webLoopback === "boolean") d.webLoopback = a.webLoopback ? "loopback" : "lan";
  if (Array.isArray(a.ports)) {
    d.ports = a.ports.map((p) => ({
      hostPort: String(p.hostPort),
      containerPort: String(p.containerPort),
      protocol: p.protocol === "udp" ? "udp" : "tcp",
      bind: p.bind === "loopback" ? "loopback" : "lan",
    }));
  }
  if (Array.isArray(a.extraMounts)) {
    d.extraMounts = a.extraMounts.map((m) => ({
      sourceKind: m.sourceKind === "external" ? "external" : "share",
      source: m.source,
      subpath: m.subpath ?? "",
      target: m.target,
      readOnly: Boolean(m.readOnly),
    }));
  }
  if (a.networkMode) d.networkMode = a.networkMode;
  if (a.vpnApp) d.vpnApp = a.vpnApp;
  if (typeof a.memoryMb === "number") d.memoryMb = a.memoryMb;
  if (typeof a.cpuMillicores === "number") d.cpus = String(a.cpuMillicores / 1000);
  if (typeof a.shmMb === "number") d.shmMb = a.shmMb;
  if (typeof a.pidsLimit === "number") d.pidsLimit = a.pidsLimit;
  if (a.restartPolicy) d.restartPolicy = a.restartPolicy;
  if (typeof a.uid === "number") d.uid = a.uid;
  if (typeof a.gid === "number") d.gid = a.gid;
  d.nvidiaGpu = Boolean(a.nvidiaGpu);
  if (Array.isArray(a.extraDevices)) d.extraDevices = [...a.extraDevices];
  if (Array.isArray(a.extraCapabilities)) d.extraCapabilities = [...a.extraCapabilities];
  if (a.labels) d.labelRows = Object.entries(a.labels).map(([key, value]) => ({ key, value }));
  if (a.healthcheck) {
    if (a.healthcheck.disabled) {
      d.healthMode = "disabled";
    } else {
      d.healthMode = "custom";
      if (Array.isArray(a.healthcheck.test)) d.healthTest = a.healthcheck.test.join(" ");
      d.healthInterval = a.healthcheck.intervalSeconds ?? null;
      d.healthTimeout = a.healthcheck.timeoutSeconds ?? null;
      d.healthRetries = a.healthcheck.retries ?? null;
      d.healthStartPeriod = a.healthcheck.startPeriodSeconds ?? null;
    }
  }
  if (a.image) {
    d.image = imageTag(a.image);
    if (d.image !== a.image) d.imagePinned = a.image;
  }
  if (Array.isArray(a.command)) d.command = a.command.join(" ");
  if (Array.isArray(a.extraArgs)) d.extraArgs = a.extraArgs.join(" ");
  return d;
}

export function suggestShareForStorage(
  storage: AppStorage,
  shares: Share[],
  smartFolders: AppFolder[] = [],
): { value: string; create?: string } {
  const folders = smartFolders.filter((f) => f.pool && (storage.access === "ro" || f.person));
  const usable = shares.filter((s) => storage.access === "ro" || !s.readOnly);
  const role = (storage.suggestedShare ?? "").toLowerCase();
  const key = storage.key.toLowerCase();
  for (const candidate of [role, key].filter(Boolean)) {
    const exact = usable.find((s) => s.name.toLowerCase() === candidate);
    if (exact) return { value: exact.name };
    const folder = folders.find((f) => f.name.toLowerCase() === candidate);
    if (folder) return { value: folder.value };
  }
  if (role) {
    return { value: role, create: role };
  }
  return { value: usable[0]?.name ?? folders[0]?.value ?? "" };
}

export type AdvancedTab = "folders" | "network" | "env" | "resources" | "devices";
export type AdvancedField = "memory" | "cpus" | "shm" | "pids" | "uid" | "gid" | "healthTest";

export interface AdvancedValidation {
  valid: boolean;
  errors: string[];
  /** What is wrong with each field that has a place of its own. */
  fields: Partial<Record<AdvancedField, string>>;
  /** The first problem on each tab. */
  tabs: Partial<Record<AdvancedTab, string>>;
  portError: string;
  memoryError: string;
  envErrors: Record<number, string>;
  config: AdvancedConfig;
}

export type TranslateFn = (key: string, vars?: Record<string, string | number>) => string;

const DEFAULT_ERR_MESSAGES: Record<string, string> = {
  "apps-err-host-network": "Host networking is not permitted for this app by security policy.",
  "apps-err-macvlan": "Macvlan networking is not declared for this app.",
  "apps-err-vpn-choose": "Choose an installed VPN tunnel app (such as Gluetun).",
  "apps-err-vpn-ports": "Clear published ports when routing through a VPN container.",
  "apps-err-host-port-range": "Host port {port} must be between 1024 and 65535.",
  "apps-err-host-port-reserved": "Host port {port} is reserved by the server.",
  "apps-err-host-port-used": "Host port {port} is already used by another installed app.",
  "apps-err-host-port-web-conflict": "Host port {port} conflicts with the app's web port.",
  "apps-err-container-port-range": "Container port {port} must be between 1 and 65535.",
  "apps-err-mount-source": "Choose a share or external disk for every folder mount.",
  "apps-err-mount-target": "Container mount path \"{target}\" must be an absolute path without \"..\" or \"$\".",
  "apps-err-mount-dup": "Duplicate container mount path \"{target}\".",
  "apps-err-mount-subpath": "Subfolder \"{subpath}\" cannot contain \"..\" or \"$\".",
  "apps-err-cpus": "CPU limit must be between 0.1 and 64 cores.",
  "apps-err-shm": "Shared memory size must be between 16 and 8192 MiB.",
  "apps-err-pids": "PID limit must be between 64 and 32768.",
  "apps-err-uid": "PUID must be a non-root ID between 100 and 65534 (root UID 0 is refused by security policy).",
  "apps-err-gid": "PGID must be a non-root ID between 100 and 65534 (root GID 0 is refused by security policy).",
  "apps-err-device": "Device \"{device}\" is not permitted by security policy (only /dev/dri* and /dev/nvidia* are allowed).",
  "apps-err-label": "Label \"{key}\" is invalid or reserved.",
  "apps-err-hc-test": "Healthcheck test must start with CMD, CMD-SHELL, or NONE.",
  "apps-err-image": "Image override must include an explicit registry and tag or @sha256 digest.",
};

function defaultTranslate(key: string, vars?: Record<string, string | number>): string {
  let msg = DEFAULT_ERR_MESSAGES[key] ?? key;
  if (vars) {
    for (const [k, v] of Object.entries(vars)) {
      msg = msg.replaceAll(`{${k}}`, String(v));
    }
  }
  return msg;
}

export function validateAdvancedDraft(
  draft: AdvancedDraft,
  opts: {
    lanPorts?: string[];
    usedPorts: number[];
    hostNetworkAllowed?: boolean;
    macvlanAllowed?: boolean;
    vpnApps?: string[];
    tr?: TranslateFn;
  },
): AdvancedValidation {
  const tr = opts.tr ?? defaultTranslate;
  const base = validateInstallOverrides({
    webPort: draft.webPort ?? undefined,
    memoryMb: draft.memoryMb ?? undefined,
    lanPorts: opts.lanPorts,
    envRows: draft.envRows,
    usedPorts: opts.usedPorts,
  });
  const errors: string[] = [];
  const fields: AdvancedValidation["fields"] = {};
  const tabs: AdvancedValidation["tabs"] = {};
  const report = (tab: AdvancedTab, message: string, field?: AdvancedField) => {
    errors.push(message);
    tabs[tab] ??= message;
    if (field) fields[field] = message;
  };
  if (base.portError) report("network", base.portError);
  if (base.memoryError) report("resources", base.memoryError, "memory");
  for (const msg of Object.values(base.envErrors)) report("env", msg);

  const config: AdvancedConfig = {};
  if (Object.keys(base.env).length) config.env = base.env;
  if (base.webPort !== undefined) config.webPort = base.webPort;
  if (draft.webLoopback === "loopback") config.webLoopback = true;
  if (draft.webLoopback === "lan") config.webLoopback = false;
  if (base.memoryMb !== undefined) config.memoryMb = base.memoryMb;

  if (draft.networkMode) {
    if (draft.networkMode === "host" && !opts.hostNetworkAllowed) {
      report("network", tr("apps-err-host-network"));
    } else if (draft.networkMode === "macvlan" && !opts.macvlanAllowed) {
      report("network", tr("apps-err-macvlan"));
    } else if (draft.networkMode === "vpn-container") {
      if (!draft.vpnApp || !(opts.vpnApps ?? []).includes(draft.vpnApp)) {
        report("network", tr("apps-err-vpn-choose"));
      } else if (draft.webPort !== null || draft.ports.some((p) => p.hostPort.trim() || p.containerPort.trim())) {
        report("network", tr("apps-err-vpn-ports"));
      } else {
        config.networkMode = "vpn-container";
        config.vpnApp = draft.vpnApp;
      }
    } else {
      config.networkMode = draft.networkMode;
    }
  }

  const ports: PortMapping[] = [];
  for (const row of draft.ports) {
    if (!row.hostPort.trim() && !row.containerPort.trim()) continue;
    const hp = Number(row.hostPort);
    const cp = Number(row.containerPort);
    if (!Number.isInteger(hp) || hp < 1024 || hp > 65535) {
      report("network", tr("apps-err-host-port-range", { port: row.hostPort || "?" }));
    } else if (RESERVED_PORTS.has(hp)) {
      report("network", tr("apps-err-host-port-reserved", { port: hp }));
    } else if (opts.usedPorts.includes(hp)) {
      report("network", tr("apps-err-host-port-used", { port: hp }));
    } else if (base.webPort !== undefined && hp === base.webPort) {
      report("network", tr("apps-err-host-port-web-conflict", { port: hp }));
    } else if (!Number.isInteger(cp) || cp < 1 || cp > 65535) {
      report("network", tr("apps-err-container-port-range", { port: row.containerPort || "?" }));
    } else {
      ports.push({ hostPort: hp, containerPort: cp, protocol: row.protocol, bind: row.bind });
    }
  }
  if (ports.length) config.ports = ports;

  const extraMounts: ExtraMount[] = [];
  const seenTargets = new Set<string>();
  for (const m of draft.extraMounts) {
    const src = m.source.trim();
    const target = m.target.trim();
    if (!src && !target) continue;
    if (!src) {
      report("folders", tr("apps-err-mount-source"));
      continue;
    }
    if (!target.startsWith("/") || target === "/" || target.includes("..") || target.includes(":") || target.includes("$")) {
      report("folders", tr("apps-err-mount-target", { target }));
      continue;
    }
    if (seenTargets.has(target)) {
      report("folders", tr("apps-err-mount-dup", { target }));
      continue;
    }
    seenTargets.add(target);
    const sub = m.subpath.trim().replace(/^\/+|\/+$/g, "");
    if (sub.includes("..") || sub.includes("$")) {
      report("folders", tr("apps-err-mount-subpath", { subpath: sub }));
      continue;
    }
    extraMounts.push({
      sourceKind: m.sourceKind,
      source: src,
      ...(sub ? { subpath: sub } : {}),
      target,
      readOnly: m.readOnly,
    });
  }
  if (extraMounts.length) config.extraMounts = extraMounts;

  if (draft.cpus.trim()) {
    const c = Number(draft.cpus);
    if (!Number.isFinite(c) || c < 0.1 || c > 64) {
      report("resources", tr("apps-err-cpus"), "cpus");
    } else {
      config.cpuMillicores = Math.round(c * 1000);
    }
  }
  if (draft.shmMb !== null && draft.shmMb !== undefined) {
    if (!Number.isInteger(draft.shmMb) || draft.shmMb < 16 || draft.shmMb > 8192) {
      report("resources", tr("apps-err-shm"), "shm");
    } else {
      config.shmMb = draft.shmMb;
    }
  }
  if (draft.pidsLimit !== null && draft.pidsLimit !== undefined) {
    if (!Number.isInteger(draft.pidsLimit) || draft.pidsLimit < 64 || draft.pidsLimit > 32768) {
      report("resources", tr("apps-err-pids"), "pids");
    } else {
      config.pidsLimit = draft.pidsLimit;
    }
  }
  if (draft.restartPolicy) config.restartPolicy = draft.restartPolicy;

  if (draft.uid !== null && draft.uid !== undefined) {
    if (!Number.isInteger(draft.uid) || draft.uid < 100 || draft.uid > 65534) {
      report("resources", tr("apps-err-uid"), "uid");
    } else {
      config.uid = draft.uid;
    }
  }
  if (draft.gid !== null && draft.gid !== undefined) {
    if (!Number.isInteger(draft.gid) || draft.gid < 100 || draft.gid > 65534) {
      report("resources", tr("apps-err-gid"), "gid");
    } else {
      config.gid = draft.gid;
    }
  }

  // Devices & Capabilities
  if (draft.nvidiaGpu) config.nvidiaGpu = true;
  const devices = draft.extraDevices.map((d) => d.trim()).filter(Boolean);
  for (const dev of devices) {
    if (!(dev === "/dev/dri" || dev.startsWith("/dev/dri/") || dev.startsWith("/dev/nvidia")) || dev.includes("..")) {
      report("devices", tr("apps-err-device", { device: dev }));
    }
  }
  if (devices.length) config.extraDevices = devices;
  if (draft.extraCapabilities.length) config.extraCapabilities = [...draft.extraCapabilities];

  const labels: Record<string, string> = {};
  for (const row of draft.labelRows) {
    const k = row.key.trim();
    if (!k && !row.value.trim()) continue;
    if (!/^[a-zA-Z0-9._-]+$/.test(k) || k.startsWith("dev.enzim.server.") || k.startsWith("com.docker.")) {
      report("resources", tr("apps-err-label", { key: k }));
    } else {
      labels[k] = row.value;
    }
  }
  if (Object.keys(labels).length) config.labels = labels;

  if (draft.healthMode === "disabled") {
    config.healthcheck = { disabled: true };
  } else if (draft.healthMode === "custom") {
    const hc: HealthcheckOverride = { disabled: false };
    const parts = draft.healthTest.trim().split(/\s+/).filter(Boolean);
    if (parts.length) {
      if (!["CMD", "CMD-SHELL", "NONE"].includes(parts[0])) {
        report("resources", tr("apps-err-hc-test"), "healthTest");
      } else {
        hc.test = parts;
      }
    }
    if (draft.healthInterval !== null) hc.intervalSeconds = draft.healthInterval;
    if (draft.healthTimeout !== null) hc.timeoutSeconds = draft.healthTimeout;
    if (draft.healthRetries !== null) hc.retries = draft.healthRetries;
    if (draft.healthStartPeriod !== null) hc.startPeriodSeconds = draft.healthStartPeriod;
    config.healthcheck = hc;
  }

  const img = draft.image.trim();
  if (img) {
    if (!img.includes("/") || (!img.includes(":") && !img.includes("@sha256:"))) {
      report("env", tr("apps-err-image"));
    } else {
      config.image = draft.imagePinned && img === imageTag(draft.imagePinned) ? draft.imagePinned : img;
    }
  }
  const cmdParts = draft.command.trim().split(/\s+/).filter(Boolean);
  if (cmdParts.length) config.command = cmdParts;
  const argParts = draft.extraArgs.trim().split(/\s+/).filter(Boolean);
  if (argParts.length) config.extraArgs = argParts;

  return {
    valid: errors.length === 0,
    errors,
    fields,
    tabs,
    portError: base.portError,
    memoryError: base.memoryError,
    envErrors: base.envErrors,
    config,
  };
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

export function filterInstalled<T extends { id: string; name: string; version: string; dataset: string; tone: string; update: boolean; custom?: unknown }>(
  installed: T[],
  query: string,
  filter: InstalledFilter,
): T[] {
  const q = query.trim().toLowerCase();
  return installed.filter((app) => {
    if (filter === "running" && app.tone !== "success") return false;
    if (filter === "updates" && !app.update) return false;
    if (filter === "issues" && app.tone !== "error") return false;
    if (filter === "custom" && !app.custom) return false;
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

export function sameAppVersion(from: string, to: string): boolean {
  const version = shownVersion(from);
  return version !== "" && version === shownVersion(to);
}

/** An image pinned only by its digest has no version to show. */
export function shownVersion(version: string): string {
  const v = version.trim();
  return /^[0-9a-f]{10,}$/i.test(v) && /[a-f]/i.test(v) ? "" : v;
}
