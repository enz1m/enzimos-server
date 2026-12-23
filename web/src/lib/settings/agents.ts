import type { AgentAccess } from "../api/generated/AgentAccess";
import { t } from "../i18n";

/** What an agent may use, in words. */
export function allowed(access: AgentAccess): string[] {
  const level = access.level === "none" ? "" : t(`agents-level-${access.level}`);
  if (!access.sandboxes) return level ? [level] : [];
  // Beside sandboxes, the level says what it is about.
  return [t("agents-sandboxes"), ...(level ? [t("agents-server-level", { level })] : [])];
}
