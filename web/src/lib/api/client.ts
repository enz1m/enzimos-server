import { holdPage } from "../updated.ts";
import type { UpdateSchedule } from "./generated/UpdateSchedule";
import type { UpdateStatus } from "./generated/UpdateStatus";
import type { WayBackSetting } from "./generated/WayBackSetting";
import type { NearbyServer } from "./generated/NearbyServer";
import type { Peer } from "./generated/Peer";
import type { PeerJoinStart } from "./generated/PeerJoinStart";
import type { PeerJoinStarted } from "./generated/PeerJoinStarted";
import type { PeerList } from "./generated/PeerList";
import type { AiStatus } from "./generated/AiStatus";
import type { Device } from "./generated/Device";
import type { DeviceList } from "./generated/DeviceList";
import type { ApiError } from "./generated/ApiError";
import type { Disk } from "./generated/Disk";
import type { TotpSetup } from "./generated/TotpSetup";
import type { NotificationAgent } from "./generated/NotificationAgent";
import type { AgentRequest } from "./generated/AgentRequest";
import type { AlertSettings } from "./generated/AlertSettings";
import type { RunningApp } from "./generated/RunningApp";
import type { RecoveryCodes } from "./generated/RecoveryCodes";
import type { Health } from "./generated/Health";
import type { LoginResponse } from "./generated/LoginResponse";
import type { Notification } from "./generated/Notification";
import type { Session } from "./generated/Session";
import type { Account } from "./generated/Account";
import type { AppDetails } from "./generated/AppDetails";
import type { AppsOverview } from "./generated/AppsOverview";
import type { Operation } from "./generated/Operation";
import type { Role } from "./generated/Role";
import type { ServerSettings } from "./generated/ServerSettings";
import type { SharePasswordReply } from "./generated/SharePasswordReply";
import type { Snapshot } from "./generated/Snapshot";
import type { ImportCandidate } from "./generated/ImportCandidate";
import type { StorageOverview } from "./generated/StorageOverview";

/** An API failure carrying the server's stable error code. */
export class ApiFailure extends Error {
  readonly status: number;
  readonly code: string;
  readonly retryAfter?: number;

  constructor(status: number, code: string, message: string, retryAfter?: number) {
    super(message);
    this.status = status;
    this.code = code;
    this.retryAfter = retryAfter;
  }
}

let csrfToken = "";

/** Remembers the session's CSRF token for every change request. */
export function setCsrfToken(token: string): void {
  csrfToken = token;
}

export async function request<T>(method: string, path: string, body?: unknown, signal?: AbortSignal): Promise<T> {
  if (method === "GET") return ask(method, path, body, signal);
  const release = holdPage();
  try {
    return await ask(method, path, body, signal);
  } finally {
    release();
  }
}

async function ask<T>(method: string, path: string, body?: unknown, signal?: AbortSignal): Promise<T> {
  const headers: Record<string, string> = { Accept: "application/json" };
  if (body !== undefined) headers["Content-Type"] = "application/json";
  if (method !== "GET" && csrfToken) headers["X-CSRF-Token"] = csrfToken;
  let response: Response;
  try {
    response = await fetch(`/api/v1${path}`, {
      method,
      credentials: "same-origin",
      headers,
      signal,
      body: body === undefined ? undefined : JSON.stringify(body),
    });
  } catch {
    if (signal?.aborted) throw signal.reason;
    throw new ApiFailure(0, "unreachable", "network error");
  }
  if (!response.ok) {
    let error: ApiError = { code: "http-error", message: response.statusText };
    try {
      error = (await response.json()) as ApiError;
    } catch {
    }
    throw new ApiFailure(response.status, error.code, error.message, error.retryAfter);
  }
  if (response.status === 204) return undefined as T;
  const text = await response.text();
  if (!text) return undefined as T;
  try {
    return JSON.parse(text) as T;
  } catch {
    throw new ApiFailure(0, "unreachable", "incomplete response");
  }
}

export type TailscalePeer = {
  name: string; os: string | null; online: boolean; lastSeen: string | null;
};
export type RemoteApp = {
  id: string; name: string; running: boolean; port: number; public: boolean; tailnet: boolean; netbird?: boolean;
};
export type AppAccess = {
  custom?: { name: string; ports: number[]; running: boolean }[];
  netbird?: {
    status: string; controlUrl: string; ip?: string; login?: string; code?: string; reason?: string; retryable?: boolean;
    peerCount?: number; peers?: Pick<TailscalePeer, "name" | "online">[];
  } | null;
  enabled: boolean; status: string | null; login: string | null; qr: string | null;
  ip: string | null; domain: string | null; controlUrl?: string;
  peerCount?: number; peers?: TailscalePeer[]; apps: RemoteApp[];
};
export type DashboardCertificate = {
  wildcard: boolean; wildcardActive: boolean; ddns: boolean;
  dns: { checked: number; address: string | null; failed: boolean };
  domain: string | null;
  active: string | null;
  expires: number | null;
  http: boolean;
  method: string | null;
  failed: boolean;
  busy: boolean;
  nextRetry: number;
};

export type ApiKey = {
  id: string; label: string; scope: "read" | "admin"; expires: number; lastUsed: number | null;
};
export type Provider = {
  issuer: string; origin: string; clientId: string; secret: string; scopes: string;
  claim: string; adminValue: string; memberValue: string; autoCreate: boolean;
  links: { subject: string; account: string }[];
};

export type AppSample = {
  app: string;
  service: string;
  container: string;
  cpuPercent: number | null;
  memoryBytes: number | null;
  memoryLimitBytes?: number | null;
  netRxBytes?: number | null;
  netTxBytes?: number | null;
  blockReadBytes?: number | null;
  blockWriteBytes?: number | null;
};

export type HistorySample = { at: number } & Record<string, number>;
export type HistoryReply = {
  window: string;
  samples: HistorySample[];
  latest: HistorySample | null;
};

// Both inventories take the same non-blocking lock on the server. A page
// change can start both reads together, or overlap a previous page's read.
let inventoryReady = Promise.resolve();
function inventory<T>(path: string): Promise<T> {
  const result = inventoryReady.then(() => request<T>("GET", path));
  inventoryReady = result.then(() => {}, () => {});
  return result;
}

export type AccountSession = { id: string; client: string; createdAt: number; lastSeen: number; current: boolean };

/** Log text without the colour and cursor codes programs write for a terminal. */
const plainLog = (text: string) => text.replace(/\x1b(?:\[[0-?]*[ -/]*[@-~]|\][^\x07\x1b]*(?:\x07|\x1b\\))/g, "");

export const api = {
  keys: () => request<ApiKey[]>("GET", "/keys"),
  createKey: (label: string, scope: string, days: number) =>
    request<{ token: string }>("POST", "/keys", { label, scope, days }),
  revokeKey: (id: string) => request<void>("DELETE", "/keys/" + encodeURIComponent(id)),
  oidc: () => request<Provider | null>("GET", "/settings/oidc"),
  saveOidc: (config: Provider | null) => request<void>("PUT", "/settings/oidc", config),
  signInOptions: () => request<{ enabled: boolean; wayBack: boolean }>("GET", "/auth/oidc"),
  wayBack: () => request<WayBackSetting>("GET", "/settings/way-back"),
  setWayBack: (enabled: boolean, password: string) => request<void>("PUT", "/settings/way-back", { enabled, password }),
  turnOffTwoStep: (name: string, password: string) =>
    request<void>("POST", `/accounts/${encodeURIComponent(name)}/two-step-off`, { password }),
  ssh: <T>(action: string, params: object = {}) => request<T>("POST", "/settings/ssh", { ...params, action }),
  sensors: () => request<Sensor[]>("GET", "/sensors"),
  appAccess: () => request<AppAccess>("GET", "/settings/app-access"),
  changeAccess: (action: string, enabled: boolean, app?: string, controlUrl?: string, setupKey?: string) =>
    request<void>("POST", "/settings/app-access", {
      action,
      enabled,
      app,
      ...(action === "netbird" ? { managementUrl: controlUrl, setupKey } : { controlUrl }),
    }),
  setAppExposure: (app: string, exposure: "home" | "tailnet" | "netbird" | "public") =>
    request<void>("POST", "/settings/app-access", { action: "exposure", app, exposure }),
  certificate: () => request<DashboardCertificate>("GET", "/settings/certificate"),
  setCertificate: (config: {
    domain: string; email: string; method: string; secret: string;
    nameserver: string; keyName: string; ddnsSecret?: string; acceptTerms: boolean; wildcard: boolean; ddns: boolean;
  } | { domain: string; method: string; wildcard: boolean; ddns: boolean } | null) => request<void>("PUT", "/settings/certificate", config),
  mounts: <T>(action: string, params: object = {}) => request<T>("POST", "/storage/mounts", { ...params, action }),
  cloudBackup: <T>(action: string, params: object = {}) => request<T>("POST", "/settings/cloud-backup", { ...params, action }),
  appBackup: <T>(action: string, params: object = {}) => request<T>("POST", "/apps/backup", { ...params, action }),
  automation: <T>(body: unknown) => request<T>("POST", "/automation", body),
  health: () => request<Health>("GET", "/health"),
  session: () => request<Session>("GET", "/session"),
  setup: (setupToken: string, name: string, password: string, timeZone?: string) =>
    request<LoginResponse>("POST", "/setup", { setupToken, name, password, timeZone }),
  settings: () => request<ServerSettings>("GET", "/settings"),
  agents: () => request<NotificationAgent[]>("GET", "/alerts/agents"),
  addAgent: (agent: AgentRequest) => request<NotificationAgent>("POST", "/alerts/agents", agent),
  changeAgent: (id: number, agent: AgentRequest) => request<NotificationAgent>("PUT", `/alerts/agents/${id}`, agent),
  removeAgent: (id: number) => request<void>("DELETE", `/alerts/agents/${id}`),
  testAgent: (id: number) => request<{ sent: boolean }>("POST", `/alerts/agents/${id}/test`, {}),
  alertSettings: () => request<AlertSettings>("GET", "/alerts/settings"),
  setAlertSettings: (settings: AlertSettings) => request<AlertSettings>("PUT", "/alerts/settings", settings),
  apps: (refresh = false) => request<AppsOverview>("GET", `/apps${refresh ? "?refresh=true" : ""}`),
  appDetails: (id: string) => request<AppDetails>("GET", `/apps/${encodeURIComponent(id)}/details`),
  logs: (source: string, opts: { lines?: number; since?: string; search?: string } = {}) =>
    request<{ logs: string }>("GET", `/settings/logs?${new URLSearchParams({ source, lines: String(opts.lines ?? 500), since: opts.since ?? "", search: opts.search ?? "" })}`),
  smart: (disk: string) => request<SmartDetails>("GET", `/storage/disks/${encodeURIComponent(disk)}/smart`),
  notRestored: (pool: string) => request<{ files: string }>("GET", `/storage/pools/${encodeURIComponent(pool)}/not-restored`),
  smartSettings: () => request<SmartSettings>("GET", "/storage/smart-settings"),
  burnIns: () => request<BurnIn[]>("GET", "/storage/burn-ins"),
  appUsage: () => request<AppSample[]>("GET", "/apps/usage"),
  appHistory: (id: string, window = "24h") =>
    request<HistoryReply>("GET", `/history?window=${encodeURIComponent(window)}&resource=${encodeURIComponent("app:" + id)}`),
  runningApps: () => request<RunningApp[]>("GET", "/apps/running"),
  /** How the apps from a restored settings backup are coming back; null when none was restored. */
  restoreStatus: () => request<{ phase: string; apps: Record<string, string> } | null>("GET", "/settings/restore-status"),
  appLogs: (id: string, lines = 300) => request<{ logs: string }>("GET", `/apps/${encodeURIComponent(id)}/logs?lines=${lines}`).then(({ logs }) => ({ logs: plainLog(logs) })),
  setTimeZone: (timeZone: string) => request<void>("PUT", "/settings/time-zone", { timeZone }),
  setLocale: (locale: string) => request<{ locale: string }>("PUT", "/settings/locale", { locale }),
  testUps: () => request<{ accepted: boolean }>("POST", "/settings/ups/test", {}),
  factoryResetPreview: (hostname: string, password: string) =>
    request<FactoryResetPreview>("POST", "/settings/factory-reset", { hostname, password, apply: false }),
  factoryResetApply: (hostname: string, password: string) =>
    request<FactoryResetResult>("POST", "/settings/factory-reset", { hostname, password, apply: true }),
  network: () => request<NetworkOverview>("GET", "/network"),
  keepNetwork: (id: string) => request<{ kept: string }>("POST", "/network/confirm", {id}),
  undoNetwork: (id: string) => request<{ undone: string }>("POST", "/network/undo", {id}),
  offlineDevices: () => request<string[]>("GET", "/settings/name"),
  rename: (name: string) => request<{ name: string; host: string; caPem: string }>("PUT", "/settings/name", { name }),
  vpn: () => request<VpnOverview>("GET", "/vpn"),
  addVpnPeer: (name: string) => request<VpnPeerAdded>("POST", "/vpn/peers", { name }),
  ups: () => request<UpsOverview>("GET", "/settings/ups"),
  setUps: (settings: UpsRequest) => request<UpsSettings>("PUT", "/settings/ups", settings),
  powerSettings: () => request<PowerOverview>("GET", "/settings/power"),
  configBackup: async (passphrase: string, currentPassword: string): Promise<{ blob: Blob; name: string; skipped?: string[] }> => {
    const response = await fetch("/api/v1/settings/config-backup", {
      method: "POST",
      credentials: "same-origin",
      headers: { "Content-Type": "application/json", "X-CSRF-Token": csrfToken },
      body: JSON.stringify({ passphrase, currentPassword }),
    }).catch(() => {
      throw new ApiFailure(0, "unreachable", "network error");
    });
    if (!response.ok) {
      const error = (await response.json().catch(() => ({ code: "http-error", message: response.statusText }))) as ApiError;
      throw new ApiFailure(response.status, error.code, error.message, error.retryAfter);
    }
    const name = /filename="([^"]+)"/.exec(response.headers.get("Content-Disposition") ?? "")?.[1] ?? "settings.enzimos-backup";
    const warning = response.headers.get("X-Skipped-Smart-Pools");
    const skipped = warning ? JSON.parse(new TextDecoder().decode(Uint8Array.from(atob(warning), (c) => c.charCodeAt(0)))) : [];
    return { blob: await response.blob(), name, skipped };
  },
  readBackup: (setupToken: string, passphrase: string, data: string) =>
    request<RestoreSummary>("POST", "/setup/restore", { setupToken, passphrase, data, apply: false }),
  abandonRestore: (setupToken: string) => request<{ abandoned: boolean }>("POST", "/setup/restore/abandon", { setupToken }),
  restoreBackup: (setupToken: string, passphrase: string, data: string, approve: string[] = []) =>
    request<RestoreReport>("POST", "/setup/restore", { setupToken, passphrase, data, apply: true, approve }),
  bindTpm: (recoveryKey: string) => request<void>("POST", "/settings/tpm", { recoveryKey }),
  setDiskPassphrase: (password: string, recoveryKey: string, passphrase: string, confirmation: string) =>
    request<void>("POST", "/settings/disk-passphrase", { password, recoveryKey, passphrase, confirmation }),
  checkRecoveryKey: (recoveryKey: string) => request<void>("POST", "/settings/recovery-key/check", { recoveryKey }),
  prepareRecoveryKey: (password: string, recoveryKey: string) =>
    request<{ recoveryKey: string }>("POST", "/settings/recovery-key/prepare", { password, recoveryKey }),
  replaceRecoveryKey: (lastGroups: string) => request<void>("POST", "/settings/recovery-key/replace", { lastGroups }),
  unlockUnraid: (passphrase: string, writable: boolean) => request<{ unlocked: string; prepId?: string }>("POST", "/storage/unraid/unlock", { passphrase, writable }),
  unlockDataset: (dataset: string, passphrase: string) => request<{ shares: string[] }>("POST", "/storage/datasets/unlock", { dataset, passphrase }),
  lockUnraid: () => request<void>("POST", "/storage/unraid/lock"),
  unlockPool: (pool: string, passphrase: string) => request<{ health: string }>("POST", `/storage/pools/${encodeURIComponent(pool)}/unlock`, { passphrase }),
  prepareEncryption: (passphrase?: string) =>
    request<{ prepId: string; recoveryKey: string }>("POST", "/storage/encryption/prepare", passphrase ? { passphrase } : {}),
  confirmEncryption: (prepId: string, lastTwoGroups: string) =>
    request<{ confirmed: boolean }>("POST", "/storage/encryption/confirm", { prepId, lastTwoGroups }),
  unlockEncryptedPool: (pool: string, secret: string, readOnly = false) =>
    request<{ unlocked: boolean; name: string }>("POST", `/storage/pools/${encodeURIComponent(pool)}/unlock-encrypted`, { secret, readOnly }),
  unlockSmartPool: (pool: string, secret: string) =>
    request<unknown>("POST", `/storage/smart-pools/${encodeURIComponent(pool)}/unlock`, { secret }),
  resealPoolTpm: (pool: string, recoveryKey: string) =>
    request<{ resealed: boolean; name: string }>("POST", `/storage/pools/${encodeURIComponent(pool)}/reseal-tpm`, { recoveryKey }),
  setPoolPassphrase: (pool: string, recoveryKey: string, passphrase: string) =>
    request<{ name: string }>("POST", `/storage/pools/${encodeURIComponent(pool)}/passphrase`, { recoveryKey, passphrase }),
  replaceKey: (pool: string, old: string, recoveryKey: string, passphrase: string) =>
    request<{ prepId: string }>("POST", `/storage/pools/${encodeURIComponent(pool)}/replace-key`, { old, recoveryKey, ...(passphrase ? { passphrase } : {}) }),
  arrayKey: (pool: string, passphrase: string) =>
    request<{ prepId: string }>("POST", `/storage/pools/${encodeURIComponent(pool)}/array-key`, { passphrase }),
  rotatePoolKey: (pool: string, recoveryKey: string, prepId: string, opts?: { rotateWrappingKey?: boolean; retirePassphrase?: boolean; retireTpm?: boolean }) =>
    request<{ rotated: boolean; keyGeneration: number }>("POST", `/storage/pools/${encodeURIComponent(pool)}/rotate-key`, { recoveryKey, prepId, ...opts }),
  importKey: (candidate: string, recoveryKey: string) =>
    request<{ prepId: string; candidate: ImportCandidate }>("POST", `/storage/imports/${encodeURIComponent(candidate)}/key`, { recoveryKey }),
  login: (name: string, password: string) => request<LoginResponse>("POST", "/auth/login", { name, password }),
  loginCode: (pendingToken: string, code: string) =>
    request<LoginResponse>("POST", "/auth/login/totp", { pendingToken, code }),
  loginNewPassword: (pendingToken: string, newPassword: string) =>
    request<LoginResponse>("POST", "/auth/login/new-password", { pendingToken, newPassword }),
  logout: () => request<void>("POST", "/auth/logout", {}),
  changePassword: (currentPassword: string, newPassword: string) =>
    request<void>("POST", "/auth/password", { currentPassword, newPassword }),
  totpSetup: () => request<TotpSetup>("POST", "/auth/totp/setup", {}),
  totpEnable: (code: string) => request<RecoveryCodes>("POST", "/auth/totp/enable", { code }),
  totpDisable: (code: string, password?: string) => request<void>("POST", "/auth/totp/disable", { code, password }),
  disks: () => request<Disk[]>("GET", "/disks"),
  notifications: () => request<Notification[]>("GET", "/notifications"),
  markRead: (upTo: number) => request<void>("POST", "/notifications/read", { upTo }),
  smartPools: () => inventory<unknown>("/storage/smart-pools"),
  smartForecast: (
    kind: "space" | "failure-preview" | "recovery-kit" | "layout-preview" | "repair-findings" | "found",
    params: Record<string, unknown>,
  ) => request<unknown>("POST", "/storage/smart-pools/" + kind, params),
  storage: () => inventory<StorageOverview>("/storage"),
  snapshots: (dataset: string) => request<SnapshotWithSize[]>("GET", `/storage/snapshots?dataset=${encodeURIComponent(dataset)}`),
  allSnapshots: () => request<SnapshotWithSize[]>("GET", "/storage/snapshots"),
  plan: (operation: string, params: Record<string, unknown>) => request<Operation>("POST", "/operations", { operation, params }),
  submit: (id: string, planSha256: string, password?: string, vmPoolWarning?: string) =>
    request<Operation>("POST", `/operations/${id}/submit`, { planSha256, password, vmPoolWarning }),
  operation: async (id: string, wait = false) => {
    const started = performance.now();
    const op = await request<Operation>("GET", `/operations/${id}${wait ? "?wait=true" : ""}`);
    // Older servers ignore wait. Pace retries without delaying completion.
    if (wait && (op.state === "queued" || op.state === "running" || op.state === "planned")) {
      const remaining = 500 - (performance.now() - started);
      if (remaining > 0) await new Promise((resolve) => setTimeout(resolve, remaining));
    }
    return op;
  },
  accounts: () => request<Account[]>("GET", "/accounts"),
  createAccount: (name: string, password: string, role: Role) => request<Account>("POST", "/accounts", { name, password, role }),
  changeRole: (account: Account, role: Role) =>
    request<void>("POST", `/accounts/${encodeURIComponent(account.name)}/role`, { uid128: account.uid128, role }),
  sessions: (name: string) => request<AccountSession[]>("GET", `/accounts/${encodeURIComponent(name)}/sessions`),
  revokeSession: (name: string, id: string) =>
    request<void>("DELETE", `/accounts/${encodeURIComponent(name)}/sessions/${encodeURIComponent(id)}`),
  /** What keeps working after a password reset. */
  accountAccess: (name: string) =>
    request<{ devices: string[]; keys: string[]; sandboxKeys: string[] | null }>("GET", `/accounts/${encodeURIComponent(name)}/access`),
  setAccountPassword: (name: string, password: string, endAccess = false) =>
    request<void>("POST", `/accounts/${encodeURIComponent(name)}/password`, { password, endAccess }),
  removeAccount: (name: string) => request<void>("DELETE", `/accounts/${encodeURIComponent(name)}`),
  /** Without `password` the server generates one and returns it once. */
  setSharePassword: (name: string, password?: string) =>
    request<SharePasswordReply>("POST", `/accounts/${encodeURIComponent(name)}/share-password`, password ? { password } : {}),
  clearSharePassword: (name: string) => request<void>("DELETE", `/accounts/${encodeURIComponent(name)}/share-password`),
  devices: () => request<DeviceList>("GET", "/devices"),
  ai: () => request<AiStatus>("GET", "/ai"),
  removeDevice: (id: string) => request<void>("DELETE", `/devices/${encodeURIComponent(id)}`),
  allowCleanup: (id: string) => request<Device>("POST", `/devices/${encodeURIComponent(id)}/cleanup`, {}),
  stopCleanup: (id: string) => request<void>("DELETE", `/devices/${encodeURIComponent(id)}/cleanup`),
  cancelPairing: (id: string) => request<void>("DELETE", `/pairing/${encodeURIComponent(id)}`),
  setDeviceQuota: (id: string, quotaBytes: number) => request<Device>("PUT", `/devices/${encodeURIComponent(id)}/quota`, { quotaBytes }),
  updates: () => request<UpdateStatus>("GET", "/updates"),
  checkUpdates: () => request<UpdateStatus>("POST", "/updates/check", {}),
  setUpdateSchedule: (schedule: UpdateSchedule) => request<UpdateSchedule>("PUT", "/updates/schedule", schedule),
  finishUpdateSetup: () => request<void>("POST", "/updates/setup-finished"),
  scheduleUpdateOnce: (installAt: number) => request<{ installAt: number }>("PUT", "/updates/install-at", { installAt }),
  cancelScheduledUpdate: () => request<void>("DELETE", "/updates/install-at"),
  replication: <T,>(body: unknown) => request<T>("POST", "/replication", body),
  peers: () => request<PeerList>("GET", "/peers"),
  nearbyServers: () => request<NearbyServer[]>("GET", "/peers/nearby"),
  startLink: (body: PeerJoinStart) => request<PeerJoinStarted>("POST", "/peers/join", body),
  finishLink: (id: string, code: string) => request<Peer>("POST", `/peers/join/${encodeURIComponent(id)}`, { code }),
  cancelLink: (id: string) => request<void>("DELETE", `/peers/join/${encodeURIComponent(id)}`),
  unlinkServer: (id: string) => request<void>("DELETE", `/peers/${encodeURIComponent(id)}`),
};

const outOfReach = (error: unknown) => error instanceof ApiFailure && (error.status === 0 || error.status === 503);

/** An answer that never comes counts as a lost connection. */
export function answered<T>(ask: Promise<T>, ms = 30_000): Promise<T> {
  let timer: ReturnType<typeof setTimeout>;
  const late = new Promise<never>((_, reject) => {
    timer = setTimeout(() => reject(new ApiFailure(0, "unreachable", "no answer")), ms);
  });
  return Promise.race([ask, late]).finally(() => clearTimeout(timer));
}

/**
 * Asks about something that is already running until the server answers, also
 * through a short network failure or a restart. `onlost` hears when the
 * connection goes and comes back. Asking again must be harmless.
 */
export async function keepAsking<T>(ask: () => Promise<T>, onlost?: (lost: boolean) => void): Promise<T> {
  const until = performance.now() + 430_000;
  for (let lost = false; ; lost = true) {
    try {
      const answer = await answered(ask());
      if (lost) onlost?.(false);
      return answer;
    } catch (e) {
      if (!outOfReach(e)) throw e;
      if (performance.now() >= until) throw new ApiFailure(0, "change-unknown", "no answer about a running change");
      if (!lost) onlost?.(true);
      await new Promise((resolve) => setTimeout(resolve, 1500));
    }
  }
}

type Follow = {
  onprogress?: (step: string) => void;
  onlost?: (lost: boolean) => void;
  until?: (op: Operation) => boolean;
};

export async function finished(op: Operation, { onprogress, onlost, until }: Follow = {}): Promise<Operation> {
  let current = op;
  let delay = 300;
  while (!["completed", "failed", "cancelled", "uncertain"].includes(current.state) && !until?.(current)) {
    await new Promise((resolve) => setTimeout(resolve, delay));
    delay = Math.min(delay * 1.5, until ? 600 : 2000);
    current = await keepAsking(() => api.operation(current.id), onlost);
    if (current.progress) onprogress?.(current.progress);
  }
  return current;
}

/** Runs a reviewed operation and waits for it. A lost reply never runs it twice. */
export async function runPlanned(op: Operation, options: Follow & { password?: string; vmPoolWarning?: string } = {}): Promise<Operation> {
  const release = holdPage();
  try {
    return await runHeld(op, options);
  } finally {
    release();
  }
}

async function runHeld(op: Operation, options: Follow & { password?: string; vmPoolWarning?: string }): Promise<Operation> {
  if (op.operation !== "system-update") return submitPlan(op, options);
  const previous = (await answered(api.updates())).outcome?.at;
  let result: Operation;
  try {
    result = await submitPlan(op, options);
    if (result.state !== "completed" && result.state !== "uncertain") return result;
  } catch (e) {
    if (e instanceof ApiFailure && e.status > 0 && e.status < 500 && e.status !== 404) throw e;
    result = { ...op, state: "uncertain" };
  }

  // The operation finishes before reboot. Only the next boot records what actually started.
  options.onlost?.(false);
  options.onprogress?.("setup-update-starting");
  for (;;) {
    await new Promise(resolve => setTimeout(resolve, 2000));
    try {
      const { installed, outcome, restartRequired } = await answered(api.updates(), 5000);
      if (restartRequired) options.onprogress?.("restart-required");
      if (!outcome || outcome.at === previous || outcome.attempted?.sequence !== op.plan.sequence) continue;
      if (outcome.outcome === "updated") {
        if (installed?.sequence !== op.plan.sequence) continue;
        return { ...result, state: "completed" };
      }
      return { ...result, state: "failed", error: "update-failed" };
    } catch (e) {
      if (e instanceof ApiFailure && e.status === 401) throw e;
    }
  }
}

async function submitPlan(op: Operation, { password, vmPoolWarning, ...follow }: Follow & { password?: string; vmPoolWarning?: string }): Promise<Operation> {
  const submit = () => answered(api.submit(op.id, op.planSha256, password, vmPoolWarning));
  let current: Operation;
  try {
    current = await submit();
  } catch (e) {
    if (!outOfReach(e)) throw e;
    follow.onlost?.(true);
    current = await keepAsking(() => api.operation(op.id));
    // The request never arrived. Submitting the same operation again is safe.
    if (current.state === "planned") current = await keepAsking(submit);
    follow.onlost?.(false);
  }
  if (current.progress) follow.onprogress?.(current.progress);
  return finished(current, follow);
}

type Assets = { icon: (id: string) => string; screenshot: (id: string, index: number) => string };
let assets: Assets = {
  icon: (id) => `/api/v1/apps/${encodeURIComponent(id)}/icon`,
  screenshot: (id, index) => `/api/v1/apps/${encodeURIComponent(id)}/screenshots/${index}`,
};
export const useAssets = (next: Assets) => (assets = next);
export const iconUrl = (id: string) => assets.icon(id);
export const screenshotUrl = (id: string, index: number) => assets.screenshot(id, index);

/** A share the signed-in person can open in the file browser. */
export type SnapshotWithSize = Snapshot & { referencedBytes?: number | null };
export type FileShare = { restore?: boolean; name: string; displayName?: string | null; pool?: string | null; level: "read" | "write"; readOnly: boolean; snapshots: boolean; interrupted?: { snapshot: string; path: string } | null; /** It can't be opened right now. */ unavailable?: boolean; /** Its pool is not open, rather than slow to answer. */ paused?: boolean; /** The server doesn't know all folders right now. */ incomplete?: boolean };
export type FolderRestore = {
  review: string; missing: number; changed: number; equal: number; skipped: number; kept: number;
  issues: { path: string; kept: boolean }[]; needed: number; available: number; fits: boolean; done: boolean; copied: number;
};
export type RestoreResult =
  | { restored: string[]; merge?: FolderRestore; omitted?: string[]; metadataSkipped?: string[] }
  | { job: string; bytes?: number; files?: number; done?: boolean; error?: string; status?: string };
export type FileEntry = { current?: { kind: string; size: number; modified: number } | null; name: string; kind: "folder" | "file" | "other"; size: number; modified: number };
/** `deletedBy` is set on what someone else deleted, and empty if that person is unknown. */
export type DeletedFile = { id: string; path: string; deletedAt: number; deletedBy?: string; network?: boolean };
/** `everyone` says that nothing is left out: neither what others deleted nor what the person may not open. */
export type DeletedFiles = {
  items: DeletedFile[];
  everyone: boolean;
  more?: boolean;
  /** How long the share keeps files deleted over the network. 0 keeps no new ones. */
  networkDays?: number;
};
/** `unread` counts the entries that a disk couldn't read. They are not in `entries`. */
export type FileListing = { networkDeleted?: string; next?: string | null; unread?: number; share: string; path: string; writable: boolean; entries: FileEntry[] };
export type FileOrder = { sort?: "name" | "size" | "modified"; down?: boolean; limit?: number };
/** What a search found in one share. `more` stopped at the most one share returns, `unfinished` ran out of time. */
export type FilesFound = { share: string; entries: (FileEntry & { path: string })[]; more?: boolean; unfinished?: boolean; unread?: number };
export type FileSnapshot = { name: string; createdAt: number; automatic?: string[] };

const at = (share: string) => `/files/${encodeURIComponent(share)}`;
const query = (params: Record<string, string | undefined>) =>
  new URLSearchParams(Object.entries(params).filter((e): e is [string, string] => e[1] !== undefined && e[1] !== "")).toString();

export const files = {
  shares: () => request<FileShare[]>("GET", "/files"),
  list: (share: string, path: string, snapshot?: string, cursor?: string, order: FileOrder = {}) =>
    request<FileListing>("GET", `${at(share)}/list?${query({ path, snapshot, cursor, sort: order.sort, down: order.down ? "true" : undefined, limit: order.limit?.toString() })}`),
  /** Searches every share, or only `within` a folder. Each share answers on its own. */
  search: async (name: string, within: { share: string; path: string; snapshot?: string; retry?: "true" } | undefined, found: (part: FilesFound) => void, signal: AbortSignal) => {
    const response = await fetch(`/api/v1/files/search?${query({ query: name, ...within })}`, { credentials: "same-origin", signal });
    if (!response.ok) {
      const { code = "http-error", message = "" } = await response.json().catch(() => ({}));
      throw new ApiFailure(response.status, code, message);
    }
    const reader = response.body!.pipeThrough(new TextDecoderStream()).getReader();
    let rest = "";
    for (;;) {
      const { done, value = "" } = await reader.read();
      const lines = (rest + value).split("\n");
      rest = lines.pop()!;
      for (const line of lines) found(JSON.parse(line));
      if (done) return;
    }
  },
  snapshots: (share: string) => request<FileSnapshot[]>("GET", `${at(share)}/snapshots`),
  startFolder: (share: string, path: string, name: string, signal?: AbortSignal) => request<{stage: string}>("POST", `${at(share)}/start-folder`, { path, name }, signal),
  mkdir: (share: string, path: string, name: string, signal?: AbortSignal) => request<unknown>("POST", `${at(share)}/mkdir`, { path, name }, signal),
  rename: (share: string, path: string, name: string, signal?: AbortSignal) => request<unknown>("POST", `${at(share)}/rename`, { path, name }, signal),
  copy: (from: string, paths: string[], destination: string, to: string) =>
    request<RestoreResult>("POST", `${at(destination)}/copy`, { from, paths, to }),
  /** `was` is each file's size and date as shown. A file that differs now is not moved. `error` says why only the first `moved` were. */
  move: (share: string, paths: string[], to: string, was: [number, number][]) => request<{ moved: number; error?: string }>("POST", `${at(share)}/move`, { paths, to, was }),
  trash: (share: string, paths: string[]) => request<{ ids: string[]; remaining?: [string, string][]; error?: string }>("POST", `${at(share)}/trash`, { paths }),
  deleted: (share: string) => request<DeletedFiles>("POST", `${at(share)}/deleted`, {}),
  /** `renamed` holds the new names of items whose own name was taken. */
  undelete: (share: string, ids: string[]) => request<{ renamed?: string[] }>("POST", `${at(share)}/undelete`, { ids }),
  /** `others` confirms that the items include some that someone else deleted. */
  purge: (share: string, ids: string[], others = false) => request<unknown>("POST", `${at(share)}/purge`, { ids, permanent: true, others }),
  remove: (share: string, paths: string[], versions?: string[]) => request<unknown>("POST", `${at(share)}/erase`, { paths, versions, permanent: true }),
  restore: (share: string, snapshot: string, paths: string[]) => request<RestoreResult>("POST", `${at(share)}/restore`, { snapshot, paths, background: true }),
  /** Compares a folder with an earlier version ("review"), restores what was reviewed, or forgets an interrupted restore ("dismiss"). */
  restoreFolder: (share: string, snapshot: string, path: string, merge: string) => request<RestoreResult>("POST", `${at(share)}/restore`, { snapshot, path, merge }),
  cancelRestore: (share: string, job: string) => request<RestoreResult>("POST", `${at(share)}/restore-cancel`, { job }),
  restoreStatus: (share: string, job: string) => request<RestoreResult>("POST", `${at(share)}/restore-status`, { job }),
  prepareSelection: (share: string, path: string, names: string[], snapshot?: string) =>
    request<{ ticket: string }>("POST", `${at(share)}/selection`, { path, names, snapshot }),
  selection: (share: string, ticket: string) =>
    `/api/v1${at(share)}/selection?${query({ ticket })}`,
  archive: (share: string, path: string, snapshot?: string) =>
    `/api/v1${at(share)}/archive?${query({ path, snapshot })}`,
  url: (share: string, path: string, opts: { snapshot?: string; inline?: boolean } = {}) =>
    `/api/v1${at(share)}/download?${query({ path, snapshot: opts.snapshot, inline: opts.inline ? "true" : undefined })}`,
  upload: (share: string, path: string, file: File, progress: (done: number) => void, signal?: AbortSignal) =>
    new Promise<{ name: string }>((resolve, reject) => {
      signal?.throwIfAborted();
      const xhr = new XMLHttpRequest();
      let idle: ReturnType<typeof setTimeout>;
      let sent = 0;
      let stopped: ApiFailure | undefined;
      let complete = false;
      // The server may be naming a file it has in full. Sent again, it would be there twice.
      const abort = () => {
        clearTimeout(idle);
        if (complete) idle = setTimeout(() => xhr.abort(), 10_000);
        else xhr.abort();
      };
      function waitForProgress() {
        clearTimeout(idle);
        idle = setTimeout(() => {
          stopped = new ApiFailure(0, "upload-stalled", "upload stopped making progress");
          xhr.abort();
        }, 120_000);
      }
      signal?.addEventListener("abort", abort, { once: true });
      xhr.onloadend = () => {
        clearTimeout(idle);
        signal?.removeEventListener("abort", abort);
      };
      xhr.open("POST", `/api/v1${at(share)}/upload?${query({ path, name: file.name })}`);
      xhr.setRequestHeader("X-CSRF-Token", csrfToken);
      xhr.setRequestHeader("Content-Type", "application/octet-stream");
      xhr.upload.onprogress = (e) => {
        if (e.loaded > sent) {
          sent = e.loaded;
          waitForProgress();
        }
        if (e.lengthComputable && e.total) progress(e.loaded / e.total);
      };
      // Once the bytes are sent the server may still be syncing the file.
      xhr.upload.onloadend = () => clearTimeout(idle);
      xhr.upload.onload = () => (complete = true);
      xhr.onload = () => {
        let body: { code?: string; message?: string; name?: string } = {};
        try {
          body = JSON.parse(xhr.responseText);
        } catch {
        }
        if (xhr.status >= 200 && xhr.status < 300) resolve({ name: body.name ?? file.name });
        else reject(new ApiFailure(xhr.status, body.code ?? "http-error", body.message ?? xhr.statusText));
      };
      xhr.onerror = () => reject(new ApiFailure(0, "unreachable", "network error"));
      xhr.onabort = () => reject(stopped ?? signal?.reason ?? new DOMException("Upload cancelled", "AbortError"));
      waitForProgress();
      xhr.send(file);
    }),
};

export type SmartDetails = {
  available: boolean;
  attributes: { id?: number; name: string; value?: number; worst?: number; threshold?: number; raw: string; failing?: boolean }[];
  tests: { kind: string; result: string; passed: boolean; hours?: number }[];
  testRemainingPercent?: number | null;
  temperature?: number | null;
  powerOnHours?: number | null;
  shortMinutes?: number | null;
  longMinutes?: number | null;
  canTest: boolean;
};
export type SmartSettings = { short: string; long: string; hddWarning: number; hddCritical: number; ssdWarning: number; ssdCritical: number };
export type BurnInCounters = { reallocated: number; pending: number; uncorrectable: number; crcErrors: number; mediaErrors: number };
export type BurnIn = {
  disk: string; model: string; serial: string; sizeBytes: number; mode: string; started: number; phase: string; percent: number;
  badBlocks: number; before: BurnInCounters; after?: BurnInCounters | null; smartTest?: string | null; finished?: number | null; result?: string | null; detail: string;
};

export type UpsSettings = {
  mode: "off" | "usb" | "network"; host: string; port: number; name: string; user: string; passwordSet: boolean;
  charge: number; runtimeMinutes: number; afterMinutes: number; share: boolean; shareUser: string; sharePassword: string | null; devices: string[];
};
export type UpsRequest = {
  mode: string; host?: string; port?: number; name?: string; user?: string; password?: string;
  charge: number; runtimeMinutes: number; afterMinutes: number; share: boolean; devices: string[];
};
export type UpsStatus = {
  state: "mains" | "battery" | "low" | "unknown" | "unreachable"; charge?: number | null; runtimeSeconds?: number | null; load?: number | null;
  model?: string | null; replaceBattery?: boolean; testing?: boolean;
};
export type FactoryResetPreview = {
  erased: string[];
  kept: string[];
  pools: string[];
  smartPools?: string[];
  shares: string[];
};
export type FactoryResetResult = { applied: boolean };
export type UpsOverview = { settings: UpsSettings; status?: UpsStatus; shuttingDown?: string };
export type PowerSettings = { button: string; spinDownMinutes: number; disks: Record<string, number> };
export type PowerDisk = { id: string; name: string; model: string; serial?: string; sizeBytes: number; pool: string | null; minutes: number; own: boolean; asleep: boolean; refused: boolean };
export type PowerOverview = { settings: PowerSettings; minutes: number[]; buttons: string[]; disks: PowerDisk[] };
export type RestoreSummary = {
  server: string; createdAt: number; accounts: { name: string; role: string }[]; pools: string[]; shares: string[];
  apps: string[]; notifications: string[]; ups: string;
  smartPools?: string[];
  skippedSmartPools?: string[];
  poolStates?: Record<string, string>;
  appsWaiting?: string[];
};
export type RestoreReport = {
  accounts: string[];
  system: { pools: string[]; locked?: { name: string; state: "locked" | "needs-key" }[]; missing: { name: string; why: string }[]; shares: number; apps: string[]; appsWaiting?: string[]; ups: string; notes: string[]; outside?: { dataset: string; mountpoint: string }[] };
  /** Per app id: `queued`, `running` or `failed: …`. */
  apps?: Record<string, string>;
};

export type NetProfile = {
  uuid: string; id: string; kind: string; master: string;
  ipv4Method: string; ipv4Addresses: string[]; ipv4Gateway: string; ipv4Dns: string[];
  ipv6Method: string; ipv6Addresses: string[]; ipv6Gateway: string; mac: string;
};
export type NetInterface = {
  name: string; kind: "ethernet" | "bond" | "bridge" | "vlan" | "wifi" | "wireguard"; state: string; mac: string; mtu: number; maxMtu?: number;
  speedMbps: number | null; carrier: boolean | null; addresses: string[]; gateway4: string; gateway6: string; dns: string[];
  portOf: string; ports: string[]; vlan: { id: number | null; parent: string | null } | null; primary: boolean; managed: boolean;
  profile: NetProfile | null;
};
export type NetBridge = { name: string; ports: string[]; addresses: string[]; purpose: "lan" | "vlan" | "other"; managed: boolean };
export type NetworkOverview = {
  routerReachable?: boolean | null;
  hostname: string; interfaces: NetInterface[]; bridges: NetBridge[]; pending: { id: string; what: string; revertAt: number; remaining: number } | null;
};
export type VpnPeer = {
  id: string; name: string; publicKey: string; address: string; created: number; device: string | null;
  latestHandshake?: number | null; received?: number; sent?: number;
};
export type VpnOverview = {
  enabled: boolean; port: number; endpoint: string; lanAccess: boolean; subnet: string; serverAddress: string; publicKey: string;
  peers: VpnPeer[]; running: boolean; lanSubnets: string[];
};
export type VpnPeerAdded = { peer: VpnPeer; config: string; qrSvg: string };
// Virtual machines (docs/vms.md).
import type { ConsoleTicket } from "./generated/ConsoleTicket";
import type { IsoDownloadRequest } from "./generated/IsoDownloadRequest";
import type { IsoImage } from "./generated/IsoImage";
import type { IsoLibrary } from "./generated/IsoLibrary";
import type { VmConfig } from "./generated/VmConfig";
import type { VmDetails } from "./generated/VmDetails";
import type { ComputerCheck } from "./generated/ComputerCheck";
import type { VmHost } from "./generated/VmHost";
import type { VmOs } from "./generated/VmOs";
import type { VmStats } from "./generated/VmStats";
import type { VmsOverview } from "./generated/VmsOverview";
import type { Workloads } from "./generated/Workloads";

const vm = (name: string) => `/vms/${encodeURIComponent(name)}`;

export type VmStatsRange = "live" | "1h" | "24h" | "7d";

const sandbox = (id: string) => `/sandboxes/${encodeURIComponent(id)}`;

/** Sandboxes for coding agents, for administrators. */
export const sandboxApi = {
  overview: () => request<SandboxesOverview>("GET", "/sandboxes"),
  configure: (limits: SandboxLimits) => request<void>("PUT", "/sandboxes/settings", limits),
  turnOff: () => request<void>("POST", "/sandboxes/off"),
  stopAll: () => request<void>("POST", "/sandboxes/stop"),
  deleteAll: () => request<void>("POST", "/sandboxes/delete"),
  fetchImage: () => request<void>("POST", "/sandboxes/image"),
  create: (wish: SandboxCreate) => request<SandboxCreated>("POST", "/sandboxes", wish),
  change: (id: string, change: SandboxChange) => request<void>("PUT", sandbox(id), change),
  start: (id: string) => request<void>("POST", `${sandbox(id)}/start`),
  stop: (id: string) => request<void>("POST", `${sandbox(id)}/stop`),
  remove: (id: string) => request<void>("DELETE", sandbox(id)),
  loads: (id: string) => request<SandboxLoads>("GET", `${sandbox(id)}/loads`),
  ports: (id: string) => request<SandboxPort[]>("GET", `${sandbox(id)}/ports`),
  /** An address that lets this browser in once, within a minute. */
  page: (id: string, port: number) => request<{ url: string }>("POST", `${sandbox(id)}/ports/${port}/open`),
  ssh: (id: string) => request<SandboxSsh>("GET", `${sandbox(id)}/ssh`),
  addKey: (id: string, key: string) => request<void>("POST", `${sandbox(id)}/keys`, { key }),
  removeKey: (id: string, fingerprint: string) => request<void>("POST", `${sandbox(id)}/keys/remove`, { fingerprint }),
  async terminal(id: string, rows: number, columns: number): Promise<WebSocket> {
    const { ticket } = await request<ConsoleTicket>("POST", `${sandbox(id)}/terminal`);
    const query = new URLSearchParams({ ticket, rows: String(rows), columns: String(columns) });
    return new WebSocket(`${location.origin.replace(/^http/, "ws")}/api/v1${sandbox(id)}/terminal?${query}`, ["binary"]);
  },
};

export const vmApi = {
  overview: () => request<VmsOverview>("GET", "/vms"),
  host: () => request<VmHost>("GET", "/vms/host"),
  computerCheck: () => request<ComputerCheck>("GET", "/vms/computer-check"),
  preset: (os: VmOs, name: string, pool: string, iso: string) =>
    request<VmConfig>("GET", `/vms/presets?${new URLSearchParams({ os, name, pool, iso })}`),
  details: (name: string) => request<VmDetails>("GET", vm(name)),
  stats: (name: string, range: VmStatsRange = "live") =>
    request<VmStats>("GET", range === "live" ? `${vm(name)}/stats` : `${vm(name)}/stats?range=${encodeURIComponent(range)}`),
  screenshotUrl: (name: string, bust?: number) =>
    `/api/v1${vm(name)}/screenshot${bust ? `?t=${bust}` : ""}`,
  logs: (name: string, lines = 300) => request<{ logs: string }>("GET", `${vm(name)}/logs?lines=${lines}`),
  power: (name: string, action: string) => request<Operation>("POST", `${vm(name)}/power`, { action }),
  usbAttach: (name: string, req: { vendorId: string; productId: string; serial?: string; port?: string }) =>
    request<Operation>("POST", `${vm(name)}/usb/attach`, req),
  usbDetach: (name: string, req: { vendorId: string; productId: string; serial?: string; port?: string }) =>
    request<Operation>("POST", `${vm(name)}/usb/detach`, req),
  consoleTicket: (name: string) => request<ConsoleTicket>("POST", `${vm(name)}/console`, {}),
  library: () => request<IsoLibrary>("GET", "/vms/library"),
  download: (req: IsoDownloadRequest) => request<void>("POST", "/vms/library/downloads", req),
  removeImage: (path: string) => request<void>("DELETE", `/vms/library/${path.split("/").map(encodeURIComponent).join("/")}`),
  workloads: () => request<Workloads>("GET", "/workloads"),
};

/** Uploads a file into the library (`NAME.iso` or `vbios/NAME.rom`) with
 * progress; fetch cannot report upload progress, XMLHttpRequest can. */
export function uploadImage(path: string, file: File, onprogress: (sent: number, total: number) => void): Promise<IsoImage> {
  return new Promise((resolve, reject) => {
    const xhr = new XMLHttpRequest();
    xhr.open("PUT", `/api/v1/vms/library/${path.split("/").map(encodeURIComponent).join("/")}`);
    xhr.setRequestHeader("X-CSRF-Token", csrfToken);
    xhr.setRequestHeader("Content-Type", "application/octet-stream");
    xhr.upload.onprogress = (e) => onprogress(e.loaded, e.lengthComputable ? e.total : file.size);
    xhr.onerror = () => reject(new ApiFailure(0, "unreachable", "network error"));
    xhr.onload = () => {
      let body: unknown = null;
      try {
        body = JSON.parse(xhr.responseText);
      } catch {
      }
      if (xhr.status >= 200 && xhr.status < 300) resolve(body as IsoImage);
      else {
        const error = (body ?? { code: "http-error", message: xhr.statusText }) as ApiError;
        reject(new ApiFailure(xhr.status, error.code, error.message));
      }
    };
    xhr.send(file);
  });
}

export type Sensor = {
  id: string; chip: string; label: string; kind: "cpu" | "board" | "fan" | "power";
  value: number; unit: string; warning: number | null; critical: number | null;
  level: "ok" | "warning" | "critical";
};

import type { AgentAllow } from "./generated/AgentAllow";
import type { AgentAllowed } from "./generated/AgentAllowed";
import type { AgentAsker } from "./generated/AgentAsker";
import type { AgentChange } from "./generated/AgentChange";
import type { AgentOverview } from "./generated/AgentOverview";
import type { TlsInfo } from "./generated/TlsInfo";
import type { AiBenchmarkRequest } from "./generated/AiBenchmarkRequest";
import type { AiBenchmarkResult } from "./generated/AiBenchmarkResult";
import type { AiLanKeyCreated } from "./generated/AiLanKeyCreated";
import type { AiOverview } from "./generated/AiOverview";
import type { AiSettingsUpdate } from "./generated/AiSettingsUpdate";
import type { SandboxChange } from "./generated/SandboxChange";
import type { SandboxCreate } from "./generated/SandboxCreate";
import type { SandboxCreated } from "./generated/SandboxCreated";
import type { SandboxLimits } from "./generated/SandboxLimits";
import type { SandboxLoads } from "./generated/SandboxLoads";
import type { SandboxPort } from "./generated/SandboxPort";
import type { SandboxSsh } from "./generated/SandboxSsh";
import type { SandboxesOverview } from "./generated/SandboxesOverview";

export const agentsApi = {
  overview: () => request<AgentOverview>("GET", "/agents"),
  setEnabled: (enabled: boolean, password?: string) => request<void>("PUT", "/agents/enabled", { enabled, password }),
  ask: (query: string) => request<AgentAsker>("POST", "/agents/ask", { query }),
  connect: (body: AgentAllow) => request<AgentAllowed>("POST", "/agents/connect", body),
  change: (id: string, body: AgentChange) => request<void>("PUT", `/agents/connections/${encodeURIComponent(id)}`, body),
  certificate: () => request<TlsInfo>("GET", "/tls"),
  disconnect: (id: string) => request<void>("DELETE", `/agents/connections/${encodeURIComponent(id)}`),
};

export const aiApi = {
  overview: () => request<AiOverview>("GET", "/ai/overview"),
  updateSettings: (body: AiSettingsUpdate) => request<AiOverview>("PUT", "/ai/settings", body),
  moveModel: (id: string, identity: string) => request<AiOverview>("POST", `/ai/models/${encodeURIComponent(id)}/move`, { identity }),
  startDownload: (id: string) => request<AiOverview>("POST", `/ai/models/${encodeURIComponent(id)}/download`, {}),
  cancelDownload: (id: string) => request<AiOverview>("DELETE", `/ai/models/${encodeURIComponent(id)}/download`),
  removeModel: (id: string) => request<AiOverview>("DELETE", `/ai/models/${encodeURIComponent(id)}`),
  importPath: (path: string, title?: string) => request<AiOverview>("POST", "/ai/models/import", { path, title }),
  setDeviceAccess: (id: string, allowed: boolean) =>
    request<AiOverview>("PUT", `/ai/devices/${encodeURIComponent(id)}`, { allowed }),
  generateLanKey: () => request<AiLanKeyCreated>("POST", "/ai/lan-key", {}),
  toggleLanAccess: (enabled: boolean) => request<AiOverview>("PUT", "/ai/lan-key", { enabled }),
  revokeLanKey: () => request<AiOverview>("DELETE", "/ai/lan-key"),
  runBenchmark: (req: AiBenchmarkRequest = {}) => request<AiBenchmarkResult>("POST", "/ai/benchmark", req),
};

export function uploadGgufModel(file: File, onprogress: (sent: number, total: number) => void): Promise<AiOverview> {
  return new Promise((resolve, reject) => {
    const xhr = new XMLHttpRequest();
    xhr.onloadend = holdPage();
    xhr.open("POST", "/api/v1/ai/models/import");
    xhr.setRequestHeader("X-CSRF-Token", csrfToken);
    xhr.setRequestHeader("Content-Type", "application/octet-stream");
    xhr.setRequestHeader("X-Model-Filename", file.name);
    xhr.upload.onprogress = (e) => onprogress(e.loaded, e.lengthComputable ? e.total : file.size);
    xhr.onerror = () => reject(new ApiFailure(0, "unreachable", "network error"));
    xhr.onload = () => {
      let body: unknown = null;
      try {
        body = JSON.parse(xhr.responseText);
      } catch {
        // Ignore parse failures.
      }
      if (xhr.status >= 200 && xhr.status < 300) resolve(body as AiOverview);
      else {
        const error = (body ?? { code: "http-error", message: xhr.statusText }) as ApiError;
        reject(new ApiFailure(xhr.status, error.code, error.message));
      }
    };
    xhr.send(file);
  });
}
