import { ApiFailure } from "./api/client";
import { t } from "./i18n";

const KNOWN = new Set([
  "wrong-credentials",
  "wrong-code",
  "sign-in-expired",
  "password-too-short",
  "invalid-name",
  "name-reserved",
  "old-login",
  "forbidden",
  "already-set-up",
  "unreachable",
  "channel-unreachable",
  "smart-folder-people",
  "disk-in-pool",
  "disk-pools-unknown",
  "storage-state-unavailable",
  "ai-unavailable",
  "ai-out-of-memory",
  "ai-disabled",
  "exists",
]);

/** A sentence for the person, from an API failure or anything else thrown. */
export function describe(error: unknown): string {
  if (error instanceof ApiFailure) {
    if (error.code === "too-many-attempts") return t("error-too-many-attempts", { seconds: error.retryAfter ?? 1 });
    if (KNOWN.has(error.code)) return t(`error-${error.code}`);
    // The root service explains its refusals in plain sentences.
    if (error.code !== "internal" && error.message && error.status >= 400 && error.status < 500) return error.message;
    return t("error-generic", { code: error.code });
  }
  return t("error-generic", { code: String(error) });
}

/** A sentence for an operation that ended badly: the root service puts
 * its explanation in `result.detail` and the stable code in `error`. */
export function describeOperationError(error: string | undefined, result?: unknown): string {
  if (error === "smart-folder-people") return t(`error-${error}`);
  const detail = (result as { detail?: unknown } | null | undefined)?.detail;
  if (typeof detail === "string" && detail.trim()) return detail.trim();
  if (!error) return t("error-generic", { code: "unknown" });
  const [code, ...rest] = error.split(": ");
  if (KNOWN.has(code)) return t(`error-${code}`);
  return rest.length ? rest.join(": ") : t("error-generic", { code });
}
