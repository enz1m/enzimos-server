import type { AgentAccess } from "../api/generated/AgentAccess";
import { t } from "../i18n";

/** What an agent may use, in words. */
export function allowed(access: AgentAccess): string[] {
  const parts = [];
  if (access.sandboxes) parts.push(t("agents-sandboxes"));
  if (access.level !== "none") parts.push(t(`agents-level-${access.level}`));
  return parts;
}
