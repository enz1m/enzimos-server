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
  /** The tab with this setting, or the Users page. */
  tab: SettingsTab | "users";
  anchor: string;
  titleKey: string;
  /** Texts that also find this setting: what its page shows, and everyday words in each language. */
  names: string[];
  keywords: string;
  armReset?: boolean;
  expand?: SearchDisclosure;
}

export const searchPlace = (entry: SettingSearchEntry) =>
  SETTINGS_TABS.find((tab) => tab.id === entry.tab) ?? { icon: "users", labelKey: "nav-users" };

/**
 * Index of every heading and control across all Settings tabs, and of the sign-in settings under Users.
 * Used by instant search (`/`) to filter and jump straight to any setting.
 */
export const SETTINGS_SEARCH_INDEX: readonly SettingSearchEntry[] = [
  { id: "server-name", tab: "system", anchor: "setting-identity", titleKey: "settings-server-name", names: ["settings-identity-title", "settings-find-name"], keywords: "hostname name rename mdns local identity" },
  { id: "certificates", tab: "system", anchor: "setting-identity", titleKey: "settings-certificates", names: ["settings-certificates-dashboard", "settings-certificates-apps", "settings-find-certificate"], keywords: "certificate https browser warning trust ca secure" },
  { id: "time-zone", tab: "system", anchor: "setting-identity", titleKey: "settings-time-zone", names: ["settings-find-time"], keywords: "timezone clock time schedule utc" },
  { id: "language", tab: "system", anchor: "setting-identity", titleKey: "settings-language", names: [], keywords: "locale translation english language i18n" },
  { id: "summary", tab: "system", anchor: "setting-summary", titleKey: "settings-summary-title", names: ["settings-power-schedules"], keywords: "" },
  { id: "updates", tab: "system", anchor: "setting-updates", titleKey: "updates-title", names: ["settings-update-policy-title", "updates-check", "settings-find-updates"], keywords: "update upgrade release signed restart mirror overnight automatic tonight" },
  { id: "updates-automatic", tab: "system", anchor: "setting-updates", titleKey: "updates-automatic", names: ["updates-automatic-time", "settings-find-updates"], keywords: "overnight tonight" },
  { id: "restore-point", tab: "system", anchor: "setting-updates", titleKey: "updates-restore-point", names: ["updates-roll-back", "settings-find-updates"], keywords: "rollback roll back" },
  { id: "update-mirror", tab: "system", anchor: "setting-updates", titleKey: "settings-update-mirror", names: ["settings-change-mirror"], keywords: "channel" },
  { id: "apps-pool", tab: "system", anchor: "setting-services", titleKey: "apps-default-pool", names: ["settings-services-disclosure", "settings-apps-title"], keywords: "storage", expand: "services" },
  { id: "apps-ports", tab: "system", anchor: "setting-services", titleKey: "settings-plain-ports", names: [], keywords: "apps ports http plain", expand: "services" },
  { id: "local-ai", tab: "system", anchor: "setting-services", titleKey: "settings-ai-title", names: ["settings-services-disclosure"], keywords: "ai models", expand: "services" },
  { id: "notifications", tab: "alerts", anchor: "setting-alerts", titleKey: "alerts-title", names: ["alerts-add", "settings-open-inbox", "settings-find-notifications"], keywords: "ntfy gotify smtp email pushover discord telegram slack webhook alerts notifications channel" },
  { id: "daily-summary", tab: "alerts", anchor: "setting-alerts", titleKey: "alerts-summary", names: [], keywords: "digest report" },
  { id: "ups", tab: "alerts", anchor: "setting-ups", titleKey: "power-ups", names: ["settings-ups-self-test", "power-ups-set-up", "settings-configure", "settings-find-ups"], keywords: "ups battery apc nut shutdown outage charge runtime self-test" },
  { id: "tpm", tab: "security", anchor: "setting-boot", titleKey: "boot-title", names: ["boot-unlock", "boot-rebind", "settings-find-disk-lock"], keywords: "tpm luks encryption lockdown rebind sealed" },
  { id: "secure-boot", tab: "security", anchor: "setting-boot", titleKey: "boot-secure", names: ["boot-lockdown", "boot-enable-title"], keywords: "mok uefi firmware lockdown" },
  { id: "disk-encryption", tab: "security", anchor: "setting-boot", titleKey: "boot-disk", names: ["disk-passphrase", "settings-find-disk-lock"], keywords: "luks encryption passphrase" },
  { id: "recovery-key", tab: "security", anchor: "setting-boot", titleKey: "boot-recovery-key", names: ["disk-key-check-button", "disk-key-make-button", "settings-find-disk-lock"], keywords: "luks passphrase" },
  { id: "ssh", tab: "security", anchor: "setting-ssh", titleKey: "settings-ssh-access", names: ["ssh-title", "ssh-listener", "ssh-interface", "ssh-host", "ssh-add", "ssh-remove", "settings-find-ssh"], keywords: "ssh keys terminal shell remote port 22 sftp" },
  { id: "certificate", tab: "security", anchor: "setting-certificate", titleKey: "settings-certificate", names: ["ui-certificate-dashboard-certificate", "ui-certificate-private-certificate", "ui-certificate-use-private-ca", "ui-certificate-dynamic-dns", "settings-find-certificate"], keywords: "tls https ssl certificate acme domain lets encrypt ddns" },
  { id: "forgotten-password", tab: "security", anchor: "setting-way-back", titleKey: "way-back-title", names: ["way-back-section", "settings-find-sign-in"], keywords: "password console" },
  { id: "single-sign-on", tab: "security", anchor: "setting-advanced", titleKey: "access-keys-sso", names: ["access-keys-title", "settings-access-advanced"], keywords: "login oidc sso oauth openid", expand: "access" },
  { id: "api-keys", tab: "security", anchor: "setting-advanced", titleKey: "access-keys-keys", names: ["settings-api-oidc", "access-keys-create", "settings-find-automation"], keywords: "api token", expand: "access" },
  { id: "automation", tab: "security", anchor: "setting-advanced", titleKey: "ui-automation-access-automation", names: ["ui-automation-access-full-access", "settings-find-automation"], keywords: "automation root scripts", expand: "access" },
  { id: "sign-in-password", tab: "users", anchor: "", titleKey: "user-sign-in-password", names: ["account-title", "settings-find-sign-in"], keywords: "password" },
  { id: "two-step", tab: "users", anchor: "", titleKey: "account-totp", names: ["settings-find-two-step"], keywords: "login 2fa mfa totp otp" },
  { id: "share-password", tab: "users", anchor: "", titleKey: "share-password", names: [], keywords: "smb samba password" },
  { id: "agents", tab: "agents", anchor: "setting-agents", titleKey: "agents-use", names: ["agents-connected", "agents-certificate", "settings-find-agents"], keywords: "ai agent mcp codex claude assistant connect" },
  { id: "power-policy", tab: "power", anchor: "setting-power", titleKey: "power-title", names: ["power-save", "settings-find-power"], keywords: "power sleep idle" },
  { id: "power-button", tab: "power", anchor: "setting-power", titleKey: "power-button", names: [], keywords: "button press" },
  { id: "spin-down", tab: "power", anchor: "setting-power", titleKey: "power-spin-down", names: ["settings-find-power"], keywords: "spindown sleep idle disks standby hdd" },
  { id: "cpu-governor", tab: "power", anchor: "setting-power", titleKey: "settings-cpu-governor", names: ["settings-hw-connectivity", "settings-find-power"], keywords: "cpu processor performance powersave" },
  { id: "wake-on-lan", tab: "power", anchor: "setting-power", titleKey: "settings-lan-wifi-tools", names: ["settings-wol-on", "settings-wol-off", "settings-wol-send-label", "settings-wol-send-button", "settings-find-network"], keywords: "wake-on-lan wol lan" },
  { id: "wifi", tab: "power", anchor: "setting-power", titleKey: "settings-wifi-join", names: ["settings-wifi-ssid", "settings-wifi-password", "settings-wifi-adapter", "settings-find-network"], keywords: "wifi wi-fi wireless wlan" },
  { id: "power-actions", tab: "power", anchor: "setting-power-actions", titleKey: "settings-power-actions", names: ["settings-power-actions-row", "settings-restart-button", "settings-shutdown-button", "settings-find-restart"], keywords: "restart reboot shutdown power off" },
  { id: "smart-scrub", tab: "power", anchor: "setting-smart", titleKey: "disk-checks-title", names: ["disk-checks-short", "disk-checks-long", "settings-find-disks"], keywords: "smart hdd ssd self-test health check" },
  { id: "disk-temperature", tab: "power", anchor: "setting-smart", titleKey: "disk-checks-hdd", names: ["disk-checks-ssd", "disk-checks-warm", "disk-checks-hot", "settings-find-disks"], keywords: "temperature hdd ssd nvme heat" },
  { id: "scrub-schedules", tab: "power", anchor: "setting-smart", titleKey: "settings-scrub-schedules", names: ["settings-find-disks"], keywords: "scrub parity zfs btrfs" },
  { id: "sensors", tab: "power", anchor: "setting-smart", titleKey: "sensors-title", names: ["sensors-disk", "settings-rail-hardware-title"], keywords: "sensors fan temperature thermal hardware", expand: "sensors" },
  { id: "config-backup", tab: "backup", anchor: "setting-backup", titleKey: "config-backup", names: ["settings-backup-card-title", "config-backup-title", "settings-find-backup"], keywords: "backup restore export encrypted passphrase" },
  { id: "cloud-backup", tab: "backup", anchor: "setting-backup", titleKey: "backups-title", names: ["settings-find-backup"], keywords: "cloud s3 backblaze b2 rclone offsite" },
  { id: "logs", tab: "backup", anchor: "setting-backup", titleKey: "settings-logs", names: ["settings-logs-show", "settings-find-logs"], keywords: "logs journal debug" },
  { id: "diagnostics", tab: "backup", anchor: "setting-backup", titleKey: "settings-diagnostics", names: ["settings-diagnostics-export", "settings-find-logs"], keywords: "diagnostics support bundle debug" },
  { id: "factory-reset", tab: "backup", anchor: "setting-factory-reset", titleKey: "settings-factory-reset", names: ["settings-factory-reset-row", "settings-factory-reset-button", "settings-find-reset"], keywords: "factory reset wipe erase defaults danger", armReset: true },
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
  const plain = (text: string) => text.toLowerCase().replaceAll("’", "'").replaceAll("-", " ").trim();
  const tokens = plain(query).split(/\s+/).filter(Boolean);
  if (tokens.length === 0) return [];
  const matches = (...texts: string[]) => {
    const text = plain(texts.join(" "));
    return tokens.every((token) => text.includes(token));
  };
  const titled = (entry: SettingSearchEntry) => Number(plain(translate(entry.titleKey)).includes(plain(query)));
  return SETTINGS_SEARCH_INDEX
    .filter((entry) => matches(entry.keywords, ...[entry.titleKey, searchPlace(entry).labelKey, ...entry.names].map(translate)))
    .sort((a, b) => titled(b) - titled(a));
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
