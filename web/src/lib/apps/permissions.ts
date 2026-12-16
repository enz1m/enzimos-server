import type { AppPermissions } from "../api/generated/AppPermissions";
import type { AppExpansion } from "../api/generated/AppExpansion";
import { t } from "../i18n";

/** What an app may use, as short sentences for review. */
export function describePermissions(p: AppPermissions): string[] {
  const out: string[] = [];
  for (const s of p.storage) {
    out.push(t(`permission-storage-${s.kind}-${s.access}`, { label: s.label }));
  }
  if (p.gpu !== "none") out.push(t(`permission-gpu-${p.gpu}`));
  if (p.hostNetwork) out.push(t("permission-host-network"));
  if (p.lanPorts.length) out.push(t("permission-lan-ports", { ports: p.lanPorts.join(", ") }));
  if (p.capabilities.length) out.push(t("permission-capabilities", { capabilities: p.capabilities.join(", ") }));
  if (p.ai) out.push(t("permission-ai"));
  return out;
}

/** One thing an update would newly allow, as a short sentence. */
export function describeExpansion(x: AppExpansion): string {
  switch (x.kind) {
    case "storage":
      return t("expansion-storage", { key: x.value });
    case "storage-access":
      return t("expansion-storage-access", { key: x.value });
    case "gpu":
      return t(`permission-gpu-${x.value === "required" ? "required" : "optional"}`);
    case "host-network":
      return t("permission-host-network");
    case "port":
      return t("permission-lan-ports", { ports: x.value });
    case "capability":
      return t("permission-capabilities", { capabilities: x.value });
    case "ai":
      return t("permission-ai");
    default:
      return `${x.kind} ${x.value}`.trim();
  }
}
