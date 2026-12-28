import { api } from "../../lib/api/client";
import type { CustomWebPort } from "../../lib/api/generated/CustomWebPort";
import { customReasonText, type CustomReason } from "../../lib/errors";
import { bytes } from "../../lib/format";
import { dateLocale, t } from "../../lib/i18n";
import { readOnlySystem, type Stack } from "./import";

export type Image = { registry: string; repository: string; reference: string; config: string; manifest: string; index: string; entrypoint: string[]; command: string[]; health: boolean };
export type Plan = { id: string; stack: Stack; images: Record<string, Image>; users: Record<string, number>; full: boolean; secret_versions: Record<string, Record<string, string>>; confirmed_reuse?: string[]; kept?: string };
export type AppState = { code: string; service?: string; exit?: number | null; detail?: string; reason?: CustomReason };
export type CustomApp = { poolDestroyed?: boolean; deletedPool?: string | null; id: string; revision: string; plan: Plan; desired: boolean; previousDefinition: boolean; state: AppState; snapshot?: string; beforeRestore?: { path: string; at: number } | null; log?: string | null };
export type Review = { ticket: string; revision: string; plan: Plan; previous?: Plan };
export type Inventory = { apps: CustomApp[]; pools: string[]; shares: string[]; enabled: boolean; kept?: number };
/** Data that stayed when its app was removed. Without a name and date when the server has no note of the removal. */
export type Kept = { id: string; name: string; removed: number | null; changed: number | null; pool: string; bytes: number; dataGib: number; folders: { name: string; target: string | null }[] };

export type Task =
  | { kind: "add"; recovered?: { stack: Stack; secrets: Record<string, Record<string, string>> } }
  | { kind: "replace"; app: CustomApp; /** Shows this part's "Run as the root user" first. */ root?: string }
  | { kind: "review"; app: CustomApp; prior?: boolean; writable?: string[] };

export const send = <T,>(action: string, body = {}) => api.automation<T>({ action: "custom-" + action, ...body });

export const keptName = (kept: Kept) => kept.name || t("custom-kept-unknown");
export const keptDetails = (kept: Kept) =>
  [
    kept.removed && t("custom-kept-removed", { date: new Date(kept.removed * 1000).toLocaleDateString(dateLocale(), { dateStyle: "medium" }) }),
    !kept.removed && kept.changed && t("custom-kept-changed", { date: new Date(kept.changed * 1000).toLocaleString(dateLocale(), { dateStyle: "medium", timeStyle: "short" }) }),
    kept.bytes && bytes(kept.bytes),
  ].filter(Boolean).join(" · ");

export function stateTone({ code }: AppState): "success" | "accent" | "neutral" | "error" {
  if (code === "running") return "success";
  if (["starting", "downloading", "registry-waits", "stopping"].includes(code)) return "accent";
  return code === "stopped" || code === "paused" ? "neutral" : "error";
}

export function stateText({ state, plan }: CustomApp) {
  const text = [
    t("ui-custom-state-" + state.code),
    state.reason && customReasonText(state.reason),
    state.detail,
    state.exit == null ? "" : t("ui-custom-state-exit", { code: String(state.exit) }),
  ].filter(Boolean).join(" · ");
  const service = state.service ?? state.reason?.service;
  return service && Object.keys(plan.stack.services).length > 1 ? service + ": " + text : text;
}

export function customWebUrl(port: CustomWebPort, server = "") {
  const hostName = server && /^(localhost|127\..*|\[::1\])$/i.test(location.hostname) ? `${server}.local` : location.hostname;
  const host = ["", "0.0.0.0", "::"].includes(port.hostIp) ? hostName : port.hostIp;
  const scheme = [443, 8443, 9443].includes(port.target) ? "https" : "http";
  return `${scheme}://${host}:${port.published}/`;
}

export function pages(stack: Stack, server = "") {
  return Object.entries(stack.services).flatMap(([service, s]) =>
    s.ports
      .filter((p) => p.protocol === "tcp" && !p.hostIp.startsWith("127.") && p.hostIp !== "::1")
      .map((p) => ({ service, url: customWebUrl(p, server) })),
  );
}

export function mainImage({ plan }: CustomApp) {
  return plan.images[pages(plan.stack)[0]?.service] ?? Object.values(plan.images)[0];
}

export function publisher(image: Image) {
  const [owner, ...rest] = image.repository.split("/");
  return rest.length && owner !== "library" ? t("custom-app-publisher", { name: owner, registry: image.registry }) : image.registry;
}

/** The part that stopped because it couldn't change the owner of its folder, which only root can do. */
export function blockedOwner({ log, state, plan }: CustomApp) {
  if (state.code !== "exited" || !log || !/\bch(own|grp)\b.*operation not permitted/i.test(log)) return;
  const service = state.service && plan.stack.services[state.service];
  // On a share or a server folder this can fail for root as well.
  const own = service && !service.rootUser && service.mounts.some((m) => m.kind === "data");
  return own ? state.service : undefined;
}

/** Parts that stopped on a write to a read-only place while their system files are kept read-only. */
export function blockedWrites({ log, state, plan }: CustomApp) {
  if (state.code !== "exited" || !log || !/read-only file system/i.test(log)) return [];
  return Object.entries(plan.stack.services)
    .filter(([key, s]) => key === state.service && readOnlySystem(s))
    .map(([key]) => key);
}
