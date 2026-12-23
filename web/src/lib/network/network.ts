import type {
  AppAccess,
  DashboardCertificate,
  NetInterface,
  NetworkOverview,
  RemoteApp,
  VpnOverview,
} from "../api/client";
import type { SystemStats } from "../api/generated/SystemStats";

/** Gives the text of a key; pass `t`. */
export type Say = (key: string, args?: Record<string, string | number>) => string;

export type AppExposureMode = "home" | "netbird" | "tailscale" | "public";
export type BackendAppExposure = "home" | "netbird" | "tailnet" | "public";

export const DEFAULT_TAILSCALE_CONTROL_URL = "https://login.tailscale.com";

export type TrafficSample = {
  at: number;
  "Receive B/s"?: number;
  "Transmit B/s"?: number;
  [key: string]: number | undefined;
};

export type WifiAdapterStatus = {
  device: string;
  enabled: boolean | null;
  ssid: string | null;
};

export type WifiNetwork = {
  ssid: string;
  signal: number;
  security: string;
  connected: boolean;
};

export type HardwareNetworkStatus = {
  wifi: string[];
  wifiAdapters?: WifiAdapterStatus[];
  wired: { name: string; enabled: boolean }[];
};

/** Effective exposure level for an installed web app. */
export function appExposure(app: RemoteApp): AppExposureMode {
  if (app.public) return "public";
  if (app.netbird) return "netbird";
  if (app.tailnet) return "tailscale";
  return "home";
}

/** Maps UI mode to the atomic `/api/v1/settings/app-access` exposure value. */
export function exposureTarget(mode: AppExposureMode): BackendAppExposure {
  return mode === "tailscale" ? "tailnet" : mode;
}

/**
 * Computes which grants differ between the app's current flags and the
 * requested mode. Returns an empty array only when all flags already
 * match the requested exclusive mode.
 */
export function appExposureChanges(
  app: RemoteApp,
  target: AppExposureMode,
): { action: "public" | "tailnet" | "netbird"; enabled: boolean }[] {
  const changes: { action: "public" | "tailnet" | "netbird"; enabled: boolean }[] = [];
  if (target === "netbird" && !app.netbird) changes.push({ action: "netbird", enabled: true });
  if (target !== "netbird" && app.netbird) changes.push({ action: "netbird", enabled: false });
  if (target === "home" || target === "netbird") {
    if (app.public) changes.push({ action: "public", enabled: false });
    if (app.tailnet) changes.push({ action: "tailnet", enabled: false });
  } else if (target === "tailscale") {
    if (!app.tailnet) changes.push({ action: "tailnet", enabled: true });
    if (app.public) changes.push({ action: "public", enabled: false });
  } else {
    if (!app.public) changes.push({ action: "public", enabled: true });
    if (app.tailnet) changes.push({ action: "tailnet", enabled: false });
  }
  return changes;
}

/** Primary reachable URL for an app under its current exposure mode. */
export function appAccessUrl(
  app: RemoteApp,
  domain: string | null | undefined,
  tailscaleIp: string | null | undefined,
  netbirdIp?: string,
): string | null {
  if (!app.running) return null;
  if (app.public && domain) return `https://${app.id}.${domain}`;
  if (app.netbird && netbirdIp) return `http://${netbirdIp}:${app.port}`;
  if (app.tailnet && tailscaleIp) return `http://${tailscaleIp}:${app.port}`;
  return null;
}

/** Returns true when a custom Headscale control server origin is configured. */
export function isCustomControlUrl(url: string | null | undefined): boolean {
  if (!url) return false;
  return url.trim().replace(/\/+$/, "").toLowerCase() !== DEFAULT_TAILSCALE_CONTROL_URL;
}

/** Short host[:port] label for a configured control server URL. */
export function controlServerHost(url: string | null | undefined): string {
  if (!url) return "login.tailscale.com";
  try {
    return new URL(url).host;
  } catch {
    return url;
  }
}

/**
 * Validates and normalizes an HTTPS origin (`https://host[:port]`) for a
 * custom Headscale control server. Rejects credentials, paths, query strings,
 * fragments, and non-HTTPS schemes.
 */
export function validateControlUrl(raw: string): string | null {
  const trimmed = raw.trim();
  if (!trimmed) return null;
  let parsed: URL;
  try {
    parsed = new URL(trimmed);
  } catch {
    return null;
  }
  if (parsed.protocol !== "https:") return null;
  if (!parsed.hostname) return null;
  if (parsed.username || parsed.password) return null;
  if (parsed.pathname && parsed.pathname !== "/") return null;
  if (parsed.search || parsed.hash) return null;
  return parsed.origin;
}

/** Formats backend refusal errors with clear, actionable guidance. */
export function describeNetworkRefusal(error: unknown, fallback: (e: unknown) => string, say: Say): string {
  const err = error as { code?: unknown; status?: unknown; message?: unknown } | null | undefined;
  if (err && typeof err.code === "string") {
    if (err.code === "certificate-required") {
      return say("net-cert-required");
    }
    if (err.code === "logout-failed") {
      return say("net-logout-failed");
    }
  }
  return fallback(error);
}

/** Whole days until certificate expiration, or null when unknown. */
export function certDaysRemaining(
  expires: number | null | undefined,
  nowSec: number = Math.floor(Date.now() / 1000),
): number | null {
  if (!expires) return null;
  return Math.max(0, Math.round((expires - nowSec) / 86400));
}

export type CertSummary = {
  tone: "success" | "warning" | "error" | "neutral";
  badge: string;
  domain: string;
  detail: string;
  active: boolean;
};

const METHOD_LABELS: Record<string, string> = {
  cloudflare: "Cloudflare DNS",
  rfc2136: "RFC 2136 DNS",
  http: "HTTP-01",
};

/** Compact summary for the Certificate & DDNS card and verdict tile. */
export function certStatusSummary(
  cert: DashboardCertificate | null | undefined,
  say: Say,
  nowSec: number = Math.floor(Date.now() / 1000),
): CertSummary {
  if (!cert) {
    return {
      tone: "neutral",
      badge: say("net-cert-private"),
      domain: say("net-cert-none"),
      detail: say("net-cert-hint"),
      active: false,
    };
  }
  const days = certDaysRemaining(cert.expires, nowSec);
  const methodLabel = (cert.method && METHOD_LABELS[cert.method]) || cert.method || "ACME";
  const displayDomain = cert.wildcard && cert.domain ? `*.${cert.domain}` : cert.active ?? cert.domain ?? say("net-cert-private");
  const pending =
    cert.busy ||
    Boolean(cert.domain && !cert.failed && (cert.active !== cert.domain || (cert.wildcard && !cert.wildcardActive)));

  if (cert.failed && cert.domain) {
    return {
      tone: "error",
      badge: say("ui-certificate-could-not-verify"),
      domain: displayDomain,
      detail: methodLabel,
      active: false,
    };
  }
  if (pending && cert.domain) {
    return {
      tone: "warning",
      badge: say("ui-certificate-verifying"),
      domain: displayDomain,
      detail: `${methodLabel} · ${say("net-cert-requesting")}`,
      active: false,
    };
  }
  if (cert.active) {
    const parts = [methodLabel, say("net-cert-auto")];
    if (cert.ddns) parts.push(cert.dns.failed ? say("net-ddns-retrying") : say("net-ddns-active"));
    return {
      tone: days !== null && days <= 14 ? "warning" : "success",
      badge: days !== null ? say("net-cert-days", { days }) : say("ui-certificate-trusted"),
      domain: displayDomain,
      detail: parts.join(" · "),
      active: true,
    };
  }
  return {
    tone: "neutral",
    badge: say("net-cert-private"),
    domain: say("ui-certificate-private-certificate"),
    detail: say("net-cert-hint"),
    active: false,
  };
}

/** First non-link-local IPv4 address of an interface, stripped of CIDR suffix if requested. */
export function primaryIpv4(iface: NetInterface | null | undefined, withCidr = false): string {
  if (!iface) return "";
  const v4 = iface.addresses.find((a) => !a.includes(":")) ?? "";
  return withCidr ? v4 : v4.split("/")[0] ?? "";
}

export function primaryInterface(interfaces: NetInterface[]): NetInterface | null {
  const visible = interfaces.filter((i) => i.kind !== "wireguard");
  return (
    visible.find((i) => i.primary) ??
    visible.find((i) => i.state.startsWith("connected") && !i.portOf) ??
    visible.find((i) => !i.portOf && i.profile) ??
    visible[0] ??
    null
  );
}

export function editableInterfaces(interfaces: NetInterface[]): NetInterface[] {
  return interfaces.filter((i) => i.kind !== "wireguard" && !i.portOf && i.profile);
}

export function formatSpeed(speedMbps: number | null | undefined): string {
  if (!speedMbps) return "";
  return speedMbps >= 1000 ? `${speedMbps / 1000} GbE` : `${speedMbps} Mb/s`;
}

export type Verdict = {
  tone: "success" | "warning" | "error";
  title: string;
  compactTitle: string;
  homeHost: string;
  homeDetail: string;
  remoteKind: "tailscale" | "netbird" | "wireguard";
  remoteLabel: string;
  remoteAddress: string;
  remoteDetail: string;
  remoteActive: boolean;
  publicDomain: string;
  publicDetail: string;
  publicActive: boolean;
};

export function reachabilityVerdict(
  net: NetworkOverview | null,
  access: AppAccess | null | undefined,
  cert: DashboardCertificate | null | undefined,
  vpn: VpnOverview | null | undefined,
  say: Say,
  nowSec: number = Math.floor(Date.now() / 1000),
): Verdict {
  const host = net?.hostname ? `${net.hostname}.local` : "server.local";
  const main = net ? primaryInterface(net.interfaces) : null;
  const ip = primaryIpv4(main, false);
  const speed = formatSpeed(main?.speedMbps);
  const connectedLocal = Boolean(main && main.state.startsWith("connected"));
  const homeDetail = [ip, speed].filter(Boolean).join(" · ") || say(connectedLocal ? "net-state-connected" : "net-no-link");

  const tailscaleConnected = access?.status === "Running";
  const tailscaleEnabled = Boolean(access?.enabled);
  const customControl = isCustomControlUrl(access?.controlUrl);
  const vpnRunning = Boolean(vpn?.enabled && vpn?.running);

  let remoteKind: "tailscale" | "netbird" | "wireguard" = "tailscale";
  let remoteLabel = customControl ? "Headscale" : "Tailscale";
  let remoteAddress = say("net-off");
  let remoteDetail = say("net-state-disconnected");
  let remoteActive = false;

  if (tailscaleConnected) {
    remoteKind = "tailscale";
    remoteAddress = access?.ip ?? say("net-state-connected");
    const parts: string[] = [];
    if (typeof access?.peerCount === "number") {
      parts.push(say("net-devices-count", { count: access.peerCount }));
    } else {
      parts.push(say("net-state-connected"));
    }
    if (access?.netbird?.status === "Running") parts.push("NetBird");
    if (vpnRunning && vpn) {
      parts.push(`WireGuard: ${say("net-devices-count", { count: vpn.peers.length })}`);
    }
    remoteDetail = parts.join(" · ");
    remoteActive = true;
  } else if (access?.netbird?.status === "Running") {
    remoteKind = "netbird";
    remoteLabel = "NetBird";
    remoteAddress = access.netbird.ip ?? "";
    remoteDetail = controlServerHost(access.netbird.controlUrl);
    remoteActive = true;
  } else if (vpnRunning && vpn) {
    // Check running WireGuard before falling back to a waiting Tailscale login.
    remoteKind = "wireguard";
    remoteLabel = "WireGuard";
    remoteAddress = `${vpn.endpoint}:${vpn.port}`;
    remoteDetail = say("net-devices-count", { count: vpn.peers.length });
    remoteActive = true;
  } else if (tailscaleEnabled) {
    remoteKind = "tailscale";
    remoteAddress = say(access?.login ? "net-sign-in-required" : "net-state-connecting");
    remoteDetail = say(access?.login ? "ui-app-access-finish-signing-in-below" : "ui-app-access-waiting-for-the-tailscale-node");
  }

  const certInfo = certStatusSummary(cert, say, nowSec);
  const publicAppsCount = (access?.apps ?? []).filter((a) => a.public && a.running).length;
  const publicDomain = cert?.active ?? cert?.domain ?? say("net-off");
  const publicActive = certInfo.active;
  let publicDetail = certInfo.detail;
  if (certInfo.active) {
    const days = certDaysRemaining(cert?.expires, nowSec);
    const parts = [days !== null ? say("net-cert-renews", { days }) : say("net-cert-valid")];
    if (publicAppsCount > 0) parts.push(say("net-apps-count", { count: publicAppsCount }));
    publicDetail = parts.join(" · ");
  }

  // Only confirmed remote tunnels prove
  // outside reachability; a DNS-issued HTTPS certificate alone cannot verify
  // inbound router port forwarding.
  const tone = !connectedLocal ? "error" : remoteActive ? "success" : "warning";
  const title = !connectedLocal
    ? say("net-offline-title")
    : remoteActive
      ? say("net-reachable-anywhere")
      : publicActive
        ? say("net-home-https")
        : say("net-reachable-home");
  const compactTitle = !connectedLocal
    ? say("net-offline-short")
    : remoteActive
      ? say("net-anywhere-short")
      : publicActive
        ? say("net-home-https-short")
        : say("net-home-short");

  return {
    tone,
    title,
    compactTitle,
    homeHost: host,
    homeDetail,
    remoteKind,
    remoteLabel,
    remoteAddress,
    remoteDetail,
    remoteActive,
    publicDomain,
    publicDetail,
    publicActive,
  };
}

export type TrafficSeries = {
  rx: number[];
  tx: number[];
  currentRx: number;
  currentTx: number;
  maxBytes: number;
  hasHistory: boolean;
};

/** Extracts 24h RX/TX series from `/api/v1/history?window=24h` + live SSE stats. */
export function trafficSeries(samples: TrafficSample[], liveStats: SystemStats | null | undefined): TrafficSeries {
  const rx: number[] = [];
  const tx: number[] = [];
  for (const s of samples) {
    if (typeof s["Receive B/s"] === "number" || typeof s["Transmit B/s"] === "number") {
      rx.push(Math.max(0, s["Receive B/s"] ?? 0));
      tx.push(Math.max(0, s["Transmit B/s"] ?? 0));
    }
  }
  const liveRx = liveStats?.network?.reduce((sum, n) => sum + n.receiveBytesPerSecond, 0);
  const liveTx = liveStats?.network?.reduce((sum, n) => sum + n.transmitBytesPerSecond, 0);
  const currentRx = liveRx ?? rx.at(-1) ?? 0;
  const currentTx = liveTx ?? tx.at(-1) ?? 0;
  const maxBytes = Math.max(1024, ...rx, ...tx, currentRx, currentTx);
  return {
    rx,
    tx,
    currentRx,
    currentTx,
    maxBytes,
    hasHistory: rx.length >= 2,
  };
}

/** Converts a numeric series into SVG polyline and closed area path strings. */
export function buildTrafficPath(
  values: number[],
  max: number,
  width: number,
  height: number,
): { line: string; area: string } {
  if (values.length < 2 || max <= 0) return { line: "", area: "" };
  const padTop = 6;
  const padBottom = 2;
  const usableHeight = Math.max(1, height - padTop - padBottom);
  const stepX = width / (values.length - 1);
  const coords = values.map((v, idx) => {
    const x = +(idx * stepX).toFixed(1);
    const y = +(height - padBottom - Math.min(1, Math.max(0, v / max)) * usableHeight).toFixed(1);
    return `${x},${y}`;
  });
  const line = `M ${coords.join(" L ")}`;
  const area = `${line} L ${width},${height} L 0,${height} Z`;
  return { line, area };
}

export interface LiveIpLease {
  addresses?: string[];
  gateway4?: string;
  gateway6?: string;
  dns?: string[];
}

export interface StaticPrefillTarget {
  v4: string;
  address: string;
  gateway: string;
  dns: string;
  gateway6?: string;
}

/**
 * Switches an IP form to Static IPv4, pre-filling blank address, gateway,
 * and DNS fields from the interface's active DHCP lease so applying does not
 * wipe the default route or resolv.conf.
 */
export function applyStaticLeaseDefaults<T extends StaticPrefillTarget>(
  form: T,
  live: LiveIpLease | null | undefined,
): T {
  const next = { ...form, v4: "manual" as const };
  if (!next.address.trim()) {
    const v4 = (live?.addresses ?? []).find((a) => !a.includes(":"));
    if (v4) next.address = v4;
  }
  if (!next.gateway.trim() && live?.gateway4?.trim()) {
    next.gateway = live.gateway4.trim();
  }
  if (!next.dns.trim() && live?.dns?.length) {
    next.dns = live.dns.filter(Boolean).join(", ");
  }
  return next;
}

/** Returns true when a primary interface is set to Static IPv4 without a gateway. */
export function missingPrimaryGateway(
  iface: { primary?: boolean } | null | undefined,
  form: Pick<StaticPrefillTarget, "v4" | "gateway">,
): boolean {
  return Boolean(iface?.primary && form.v4 === "manual" && !form.gateway.trim());
}
