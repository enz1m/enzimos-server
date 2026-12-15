import { ApiFailure } from "./api/client";
import { t } from "./i18n";

const KNOWN = new Set([
  "wrong-credentials",
  "wrong-code",
  "sign-in-expired",
  "password-too-short",
  "invalid-name",
  "forbidden",
  "already-set-up",
  "unreachable",
]);

/** A sentence for the person, from an API failure or anything else thrown. */
export function describe(error: unknown): string {
  if (error instanceof ApiFailure) {
    if (error.code === "too-many-attempts") return t("error-too-many-attempts", { seconds: error.retryAfter ?? 1 });
    if (KNOWN.has(error.code)) return t(`error-${error.code}`);
    return t("error-generic", { code: error.code });
  }
  return t("error-generic", { code: String(error) });
}
