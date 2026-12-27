import type { BootSecurity } from "../api/generated/BootSecurity";
import type { NotificationAgent } from "../api/generated/NotificationAgent";
import type { Pool } from "../api/generated/Pool";
import type { UpdateStatus } from "../api/generated/UpdateStatus";
import type { UpsOverview } from "../api/client";

export type SettingsTab = "system" | "alerts" | "security" | "agents" | "power" | "backup";

export const SETTINGS_TABS: readonly { id: SettingsTab; icon: string; labelKey: string }[] = [
  { id: "system", icon: "download", labelKey: "settings-tab-system" },
  { id: "alerts", icon: "bell", labelKey: "settings-tab-alerts" },
  { id: "security", icon: "shield-check", labelKey: "settings-tab-security" },
  { id: "agents", icon: "sparkles", labelKey: "settings-tab-agents" },
  { id: "power", icon: "zap", labelKey: "settings-tab-power" },
  { id: "backup", icon: "archive", labelKey: "settings-tab-backup" },
] as const;

export type SearchDisclosure = "services" | "access" | "sensors";

export interface SettingSearchEntry {
  id: string;
  tab: SettingsTab;
  anchor: string;
  titleKey: string;
  keywords: string[];
  armReset?: boolean;
  expand?: SearchDisclosure;
}

/**
 * Index of every navigable setting across all Settings tabs.
 * Used by instant search (`/`) to filter and jump straight to any setting.
 */
export const SETTINGS_SEARCH_INDEX: readonly SettingSearchEntry[] = [
  { id: "server-name", tab: "system", anchor: "setting-identity", titleKey: "settings-server-name", keywords: ["hostname", "name", "rename", "mdns", "local", "identity"] },
  { id: "certificates", tab: "system", anchor: "setting-identity", titleKey: "settings-certificates", keywords: ["certificate", "https", "browser", "warning", "trust", "ca", "secure"] },
  { id: "time-zone", tab: "system", anchor: "setting-identity", titleKey: "settings-time-zone", keywords: ["timezone", "clock", "time", "schedule", "utc"] },
  { id: "language", tab: "system", anchor: "setting-identity", titleKey: "settings-language", keywords: ["locale", "translation", "english", "language", "i18n"] },
  { id: "updates", tab: "system", anchor: "setting-updates", titleKey: "updates-title", keywords: ["update", "upgrade", "release", "signed", "restart", "rollback", "restore point", "mirror", "overnight", "automatic", "tonight"] },
  { id: "apps-ports", tab: "system", anchor: "setting-services", titleKey: "settings-plain-ports", keywords: ["apps", "ports", "http", "plain", "ai", "models"], expand: "services" },
  { id: "notifications", tab: "alerts", anchor: "setting-alerts", titleKey: "alerts-title", keywords: ["ntfy", "gotify", "smtp", "email", "pushover", "discord", "telegram", "slack", "webhook", "alerts", "notifications", "channel", "summary"] },
  { id: "ups", tab: "alerts", anchor: "setting-ups", titleKey: "power-ups", keywords: ["ups", "battery", "apc", "nut", "shutdown", "outage", "charge", "runtime", "self-test"] },
  { id: "tpm", tab: "security", anchor: "setting-boot", titleKey: "boot-title", keywords: ["tpm", "luks", "encryption", "secure boot", "lockdown", "recovery key", "rebind", "sealed"] },
  { id: "ssh", tab: "security", anchor: "setting-access", titleKey: "settings-ssh-access", keywords: ["ssh", "keys", "terminal", "shell", "remote"] },
  { id: "certificate", tab: "security", anchor: "setting-access", titleKey: "settings-certificate", keywords: ["tls", "https", "ssl", "certificate", "acme", "domain"] },
  { id: "api-keys", tab: "security", anchor: "setting-access", titleKey: "settings-api-oidc", keywords: ["api", "token", "oidc", "sso", "oauth", "automation"], expand: "access" },
  { id: "agents", tab: "agents", anchor: "setting-agents", titleKey: "agents-use", keywords: ["ai", "agent", "mcp", "codex", "claude", "assistant", "connect"] },
  { id: "power-policy", tab: "power", anchor: "setting-power", titleKey: "power-title", keywords: ["power", "button", "spin down", "spindown", "sleep", "idle", "disks", "governor", "cpu", "wol", "wake", "lan", "wifi"] },
  { id: "smart-scrub", tab: "power", anchor: "setting-smart", titleKey: "disk-checks-title", keywords: ["smart", "scrub", "temperature", "hdd", "ssd", "self-test", "health", "check"] },
  { id: "sensors", tab: "power", anchor: "setting-smart", titleKey: "sensors-title", keywords: ["sensors", "fan", "temperature", "thermal", "hardware"], expand: "sensors" },
  { id: "config-backup", tab: "backup", anchor: "setting-backup", titleKey: "config-backup", keywords: ["backup", "restore", "export", "encrypted", "passphrase"] },
  { id: "cloud-backup", tab: "backup", anchor: "setting-backup", titleKey: "backups-title", keywords: ["cloud", "s3", "backblaze", "b2", "rclone", "offsite"] },
  { id: "logs-diagnostics", tab: "backup", anchor: "setting-backup", titleKey: "settings-logs", keywords: ["logs", "diagnostics", "journal", "support", "bundle", "debug"] },
  { id: "power-actions", tab: "power", anchor: "setting-power-actions", titleKey: "settings-power-actions", keywords: ["restart", "reboot", "shutdown", "power off"] },
  { id: "factory-reset", tab: "backup", anchor: "setting-factory-reset", titleKey: "settings-factory-reset", keywords: ["factory", "reset", "wipe", "erase", "defaults", "danger"], armReset: true },
];

export function parseSettingsTab(value: string | null | undefined): SettingsTab | null {
  if (!value) return null;
  const clean = value.trim().toLowerCase();
  if (clean === "system" || clean === "general" || clean === "updates") return "system";
  if (clean === "alerts" || clean === "notifications" || clean === "ups") return "alerts";
  if (clean === "security" || clean === "access" || clean === "tpm") return "security";
  if (clean === "agents" || clean === "mcp") return "agents";
  if (clean === "power" || clean === "disks" || clean === "smart") return "power";
  if (clean === "backup" || clean === "maintenance" || clean === "reset") return "backup";
  return null;
}

export function searchSettings(
  query: string,
  translate: (key: string) => string,
): SettingSearchEntry[] {
  const tokens = query
    .trim()
    .toLowerCase()
    .split(/\s+/)
    .filter(Boolean);
  if (tokens.length === 0) return [];
  return SETTINGS_SEARCH_INDEX.filter((entry) => {
    const haystack = [
      entry.id,
      entry.tab,
      translate(entry.titleKey).toLowerCase(),
      ...entry.keywords,
    ].join(" ");
    return tokens.every((tok) => haystack.includes(tok));
  });
}

export function failedToStart(status: UpdateStatus | null): boolean {
  const offered = status?.lastCheck?.release;
  const attempted = status?.outcome?.attempted;
  return !!offered && status?.outcome?.outcome === "failedToStart" &&
    attempted?.channel === offered.channel && attempted.sequence === offered.sequence &&
    attempted.released === offered.released;
}

export function isUpdateAvailable(status: UpdateStatus | null): boolean {
  const offered = status?.lastCheck?.release ?? null;
  return (
    !!offered &&
    !!status?.lastCheck?.changes.length &&
    (!status?.installed || offered.sequence > status.installed.sequence)
  );
}

/**
 * Computes the next Unix timestamp (seconds) for a local `HH:MM` target within
 * the backend's 25-hour window for `PUT /api/v1/updates/install-at`.
 */
export function nextScheduledInstant(timeHHMM: string, nowMs = Date.now()): number {
  const match = /^(\d{1,2}):(\d{2})$/.exec(timeHHMM.trim());
  const hours = match ? Math.min(23, Math.max(0, Number(match[1]))) : 3;
  const minutes = match ? Math.min(59, Math.max(0, Number(match[2]))) : 30;
  const candidate = new Date(nowMs);
  candidate.setSeconds(0, 0);
  candidate.setHours(hours, minutes, 0, 0);
  if (candidate.getTime() <= nowMs + 60_000) {
    candidate.setDate(candidate.getDate() + 1);
  }
  const nowSec = Math.floor(nowMs / 1000);
  const maxSec = nowSec + 25 * 3600 - 60;
  return Math.min(Math.floor(candidate.getTime() / 1000), maxSec);
}

export function upsNeedsAttention(ups: UpsOverview | null): boolean {
  if (!ups || ups.settings.mode === "off") return false;
  return (
    !!ups.shuttingDown ||
    !!ups.status?.replaceBattery ||
    (ups.status !== undefined && ups.status.state !== "mains")
  );
}

export function canStartUpsSelfTest(ups: UpsOverview | null): boolean {
  if (!ups || ups.settings.mode === "off") return false;
  return ups.status?.state === "mains" && ups.status?.testing !== true;
}

export function alertsNeedAttention(agents: NotificationAgent[] | null): boolean {
  return (agents ?? []).some((a) => a.enabled && !!a.lastError);
}

export function securityNeedsAttention(boot: BootSecurity | null | undefined): boolean {
  if (!boot) return false;
  if (boot.secureBoot === false) return true;
  if (boot.encryption && boot.tpm === true && boot.tpmUnlock === "none") return true;
  return false;
}

export interface TabBadges {
  systemCount: number;
  alertsDot: boolean;
  securityDot: boolean;
}

export function computeTabBadges(args: {
  updates: UpdateStatus | null;
  ups: UpsOverview | null;
  agents: NotificationAgent[] | null;
  boot: BootSecurity | null | undefined;
}): TabBadges {
  return {
    systemCount: isUpdateAvailable(args.updates) ? 1 : 0,
    alertsDot: upsNeedsAttention(args.ups) || alertsNeedAttention(args.agents),
    securityDot: securityNeedsAttention(args.boot),
  };
}

/**
 * Validates whether the guarded Factory Reset confirmation is complete.
 * Requires exact hostname match (trimmed) and a non-empty administrator password.
 */
export function canConfirmFactoryReset(args: {
  serverName: string;
  typedName: string;
  password: string;
  backendSupported: boolean;
  busy: boolean;
}): boolean {
  const expected = args.serverName.trim();
  if (!expected) return false;
  return (
    args.backendSupported &&
    !args.busy &&
    args.typedName.trim() === expected &&
    args.password.length > 0
  );
}

export function formatPoolSafetySummary(pools: Pool[]): string {
  if (!pools.length) return "Storage pools stay intact.";
  const names = pools.map((p) => p.name).join(", ");
  return pools.length === 1
    ? `Pool ${names} stays intact.`
    : `Pools ${names} stay intact.`;
}

export const LOCALE_LABELS: Record<string, string> = {
  en: "English",
  bn: "বাংলা (Bengali)",
  hi: "हिन्दी (Hindi)",
  id: "Bahasa Indonesia",
  ja: "日本語 (Japanese)",
  ru: "Русский (Russian)",
  "zh-hans": "简体中文 (Simplified Chinese)",
};

export function localeDisplayName(tag: string): string {
  return LOCALE_LABELS[tag.trim().toLowerCase()] ?? tag;
}

export function formatUptimeShort(seconds: number | null | undefined): string {
  if (seconds == null || !Number.isFinite(seconds) || seconds < 0) return "";
  const totalMinutes = Math.floor(seconds / 60);
  const days = Math.floor(totalMinutes / 1440);
  const hours = Math.floor((totalMinutes % 1440) / 60);
  const mins = totalMinutes % 60;
  if (days > 0) return `${days}d ${hours}h`;
  if (hours > 0) return `${hours}h ${mins}m`;
  return `${mins}m`;
}

export function tabScrollEdges(scrollLeft: number, clientWidth: number, scrollWidth: number): { left: boolean; right: boolean } {
  const overflow = scrollWidth - clientWidth;
  if (overflow <= 2) return { left: false, right: false };
  return {
    left: scrollLeft > 2,
    right: scrollLeft < overflow - 2,
  };
}
