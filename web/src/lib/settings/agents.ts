import type { AgentAccess } from "../api/generated/AgentAccess";
import { t } from "../i18n";

export function allowed(access: AgentAccess): string[] {
  const level = access.level === "none" ? "" : t(`agents-level-${access.level}`);
  if (!access.sandboxes) return level ? [level] : [];
  return [t("agents-sandboxes"), ...(level ? [t("agents-server-level", { level })] : [])];
}
