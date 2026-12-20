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
  if (p.coral && p.coral !== "none") out.push(t(`permission-coral-${p.coral}`));
  if (p.hostNetwork) out.push(t("permission-host-network"));
  if (p.macvlan) out.push(t("permission-macvlan"));
  if (p.vpnTunnel) out.push(t("permission-vpn-tunnel"));
  if (p.lanPorts.length) out.push(t("permission-lan-ports", { ports: p.lanPorts.join(", ") }));
  for (const c of p.capabilities) out.push(capability(c));
  if (p.ai) out.push(t("permission-ai"));
  return out;
}

/** A Linux capability in plain words, with its name for those who know it. */
function capability(name: string): string {
  const key = `capability-${name.toLowerCase().replace(/_/g, "-")}`;
  const plain = t(key);
  return plain === key ? t("permission-capabilities", { capabilities: name }) : `${plain} (${name})`;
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
    case "coral":
      return t(`permission-coral-${x.value === "required" ? "required" : "optional"}`);
    case "host-network":
      return t("permission-host-network");
    case "macvlan":
      return t("permission-macvlan");
    case "vpn-tunnel":
      return t("permission-vpn-tunnel");
    case "port":
      return t("permission-lan-ports", { ports: x.value });
    case "capability":
      return capability(x.value);
    case "ai":
      return t("permission-ai");
    default:
      return `${x.kind} ${x.value}`.trim();
  }
}
