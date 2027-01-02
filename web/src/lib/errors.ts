import { ApiFailure } from "./api/client";
import { t } from "./i18n";

const KNOWN = new Set([
  "starting",
  "model-staging-space",
  "wrong-credentials",
  "app-catalogue-older",
  "app-needs-newer-server",
  "wrong-code",
  "wrong-password",
  "authentication-failed",
  "password-unavailable",
  "recovery-key-refused",
  "recovery-key-needed",
  "recovery-key-expired",
  "recovery-key-mismatch",
  "recovery-key-incomplete",
  "old-key-kept",
  "new-key-kept",
  "agents-off",
  "agent-request-invalid",
  "sign-in-expired",
  "password-too-short",
  "invalid-name",
  "name-reserved",
  "old-login",
  "forbidden",
  "already-set-up",
  "restore-storage-exists",
  "unreachable",
  "change-unknown",
  "channel-unreachable",
  "smart-folder-people",
  "smart-snapshot-in-use",
  "disk-in-pool",
  "disk-pools-unknown",
  "storage-state-unavailable",
  "ai-unavailable",
  "ai-memory-cap",
  "ai-out-of-memory",
  "ai-disabled",
  "assistant-card-over",
  "assistant-card-changed",
  "assistant-no-model",
  "exists",
  "folder-closed",
  "disks-starting",
  "file-changed",
  "folder-full",
  "disk-read-failed",
  "pool-not-answering",
  "share-paused",
  "shares-checking",
  "upload-disk",
  "pool-newer",
  "zfs-not-loaded",
  "backup-newer",
  "backups-changed",
  "vm-key-type",
]);

/** Why the server refused a custom app or couldn't start it. */
export type CustomReason = { code: string; service?: string; detail?: string };

export function customReason(error: unknown): CustomReason | undefined {
  return error instanceof ApiFailure && error.code === "custom-app" ? JSON.parse(error.message) : undefined;
}

export function customReasonText({ code, detail = "" }: CustomReason): string {
  return t("custom-refusal-" + code, { detail });
}

export const waiting = (error: unknown) =>
  error instanceof ApiFailure && ["starting", "storage-state-unavailable"].includes(error.code);

/** A sentence for the person, from an API failure or anything else thrown. */
export function describe(error: unknown): string {
  const reason = customReason(error);
  if (reason) return [reason.service, customReasonText(reason)].filter(Boolean).join(": ");
  if (error instanceof ApiFailure) {
    if (error.code === "too-many-attempts") return t("error-too-many-attempts", { seconds: error.retryAfter ?? 1 });
    if (KNOWN.has(error.code)) return t(`error-${error.code}`);
    if (error.code.startsWith("import-refused-")) return t(error.code);
    if (error.code.startsWith("app-folder-")) return t(`apps-waiting-${error.code}`);
    // The root service explains its refusals in plain sentences.
    if (error.code !== "internal" && error.message && error.status >= 400 && error.status < 500) return error.message;
    return t("error-generic", { code: error.code });
  }
  return t("error-generic", { code: String(error) });
}

export const sentence = (error: unknown) => (error instanceof Error && !(error instanceof ApiFailure) ? error.message : describe(error));

/** What a toast says about a change that threw. Without an answer nobody knows that it failed. */
export const failure = (title: string, error: unknown): [string, string?] =>
  error instanceof ApiFailure && error.status === 0 ? [t("error-change-unknown")] : [title, describe(error)];

/** A sentence for an operation that ended badly: the root service puts
 * its explanation in `result.detail` and the stable code in `error`. */
export function describeOperationError(error: string | undefined, result?: unknown): string {
  if (error === "download-unavailable") return t("error-download-unavailable");
  if (error === "smart-folder-people") return t(`error-${error}`);
  if (error?.startsWith("import-refused-")) return t(error.split(": ")[0]);
  const detail = (result as { detail?: unknown } | null | undefined)?.detail;
  if (typeof detail === "string" && detail.trim()) return detail.trim();
  if (!error) return t("error-generic", { code: "unknown" });
  const [code, ...rest] = error.split(": ");
  if (KNOWN.has(code)) return t(`error-${code}`);
  return rest.length ? rest.join(": ") : t("error-generic", { code });
}
