// The network page's demo: wired + Wi-Fi interfaces, VLAN, app exposure,
// ACME certificate + DDNS, 24h traffic history, and WireGuard VPN.
import type {
  AppAccess,
  DashboardCertificate,
  NetInterface,
  NetworkOverview,
  VpnOverview,
  VpnPeerAdded,
} from "./lib/api/client";
import type { HardwareNetworkStatus, TrafficSample } from "./lib/network/network";

const now = Math.floor(Date.now() / 1000);
const profile = (uuid: string, id: string, method: string, address: string[] = [], gateway = "", dns: string[] = []) => ({
  uuid, id, kind: "802-3-ethernet", master: "", ipv4Method: method, ipv4Addresses: address, ipv4Gateway: gateway, ipv4Dns: dns,
  ipv6Method: "auto", ipv6Addresses: [], ipv6Gateway: "", mac: "",
});
const iface = (over: Partial<NetInterface>): NetInterface => ({
  name: "", kind: "ethernet", state: "connected", mac: "52:54:00:12:34:56", mtu: 1500, speedMbps: 1000, carrier: true,
  addresses: [], gateway4: "", gateway6: "", dns: [], portOf: "", ports: [], vlan: null, primary: false, managed: false, profile: null,
  ...over,
});

export const network: NetworkOverview = {
  hostname: "tower",
  interfaces: [
    iface({
      name: "eno1",
      primary: true,
      addresses: ["192.168.1.20/24", "fd00::5054:ff:fe12:3456/64", "fe80::5054:ff:fe12:3456/64"],
      gateway4: "192.168.1.1",
      dns: ["1.1.1.1", "9.9.9.9"],
      profile: profile("u1", "Wired connection 1", "auto", [], "", ["1.1.1.1", "9.9.9.9"]),
    }),
    iface({
      name: "wlp2s0",
      kind: "wifi",
      mac: "52:54:00:12:34:57",
      speedMbps: null,
      addresses: [],
      state: "disconnected",
      carrier: false,
      profile: null,
    }),
    iface({
      name: "eno1.20",
      kind: "vlan",
      managed: true,
      speedMbps: null,
      vlan: { id: 20, parent: "eno1" },
      addresses: ["192.168.20.2/24"],
      profile: { ...profile("u4", "enzimOS Server eno1.20", "manual", ["192.168.20.2/24"], "192.168.20.1"), kind: "vlan" },
    }),
  ],
  bridges: [],
  pending: null,
};

export const networkPending: NetworkOverview = {
  ...network,
  pending: { id: "example", remaining: 94, what: "address settings of eno1", revertAt: now + 94 },
};

export const networkAppAccess: AppAccess = {
  enabled: true,
  status: "Running",
  login: null,
  qr: null,
  ip: "100.92.14.8",
  domain: "home.example.com",
  controlUrl: "https://login.tailscale.com",
  peerCount: 4,
  peers: [
    { name: "anna-laptop", os: "linux", online: true, lastSeen: new Date((now - 45) * 1000).toISOString() },
    { name: "anna-phone", os: "ios", online: true, lastSeen: new Date((now - 120) * 1000).toISOString() },
    { name: "living-room-tv", os: "android", online: true, lastSeen: new Date((now - 600) * 1000).toISOString() },
    { name: "ben-tablet", os: "ios", online: false, lastSeen: new Date((now - 18 * 3600) * 1000).toISOString() },
  ],
  apps: [
    { id: "immich", name: "Immich", running: true, port: 2283, public: true, tailnet: false },
    { id: "jellyfin", name: "Jellyfin", running: true, port: 8096, public: true, tailnet: false },
    { id: "vaultwarden", name: "Vaultwarden", running: true, port: 8222, public: false, tailnet: true },
    { id: "syncthing", name: "Syncthing", running: true, port: 8384, public: false, tailnet: false },
  ],
};

export const networkCertificate: DashboardCertificate = {
  wildcard: true,
  wildcardActive: true,
  ddns: true,
  dns: { checked: now - 180, address: "203.0.113.42", failed: false },
  domain: "home.example.com",
  active: "home.example.com",
  expires: now + 40 * 86400,
  http: false,
  method: "cloudflare",
  failed: false,
  busy: false,
  nextRetry: 0,
};

export const networkHardware: HardwareNetworkStatus = {
  wifi: ["wlp2s0"],
  wifiAdapters: [{ device: "wlp2s0", enabled: false, ssid: null }],
  wired: [{ name: "eno1", enabled: true }],
};

export const networkTrafficHistory: TrafficSample[] = [
  14, 18, 16, 24, 38, 42, 39, 46, 54, 49, 44, 51, 47, 56, 48, 45, 52, 46, 43,
].map((mb, idx, arr) => ({
  at: now - (arr.length - 1 - idx) * 3600,
  "Receive B/s": mb * 1_000_000,
  "Transmit B/s": Math.round(mb * 0.42 * 1_000_000),
}));

export const vpn: VpnOverview = {
  enabled: true, port: 51820, endpoint: "home.example.net", lanAccess: true, subnet: "10.77.0.0/24", serverAddress: "10.77.0.1",
  publicKey: "xTIBA5rboUvnH4htodjb6e697QjLERt1NAB4mZqp8Dg=", running: true, lanSubnets: ["192.168.1.0/24"],
  peers: [
    { id: "p1", name: "Anna's phone", publicKey: "a", address: "10.77.0.2", created: now - 30 * 86400, device: null, latestHandshake: now - 140, received: 48_200_000, sent: 912_000_000 },
    { id: "p2", name: "anna-laptop", publicKey: "b", address: "10.77.0.3", created: now - 12 * 86400, device: "a1", latestHandshake: now - 3 * 86400, received: 2_100_000, sent: 16_400_000 },
    { id: "p3", name: "Ben's tablet", publicKey: "c", address: "10.77.0.4", created: now - 86400, device: null, latestHandshake: null },
  ],
};

export const vpnOff: VpnOverview = { ...vpn, enabled: false, endpoint: "", lanAccess: false, peers: [], running: false };

const config = "[Interface]\nPrivateKey = demo\nAddress = 10.77.0.5/32\nDNS = 192.168.1.1\n\n[Peer]\nPublicKey = xTIBA5rboUvnH4htodjb6e697QjLERt1NAB4mZqp8Dg=\nEndpoint = home.example.net:51820\nAllowedIPs = 10.77.0.1/32, 192.168.1.0/24\nPersistentKeepalive = 25\n";

/** A stand-in QR code: a pattern of squares (the real one comes from the server). */
function pattern(): string {
  let path = "";
  let seed = 7;
  for (let y = 0; y < 33; y++)
    for (let x = 0; x < 33; x++) {
      const finder = (x < 7 && y < 7) || (x > 25 && y < 7) || (x < 7 && y > 25);
      const ring = finder && ((x % 26) % 6 === 0 || (y % 26) % 6 === 0 || ((x % 26) >= 2 && (x % 26) <= 4 && (y % 26) >= 2 && (y % 26) <= 4));
      seed = (seed * 1103515245 + 12345) & 0x7fffffff;
      if (finder ? ring : seed % 3 === 0) path += `M${x + 4} ${y + 4}h1v1h-1z`;
    }
  return `<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 41 41" shape-rendering="crispEdges"><rect width="41" height="41" fill="#fff"/><path fill="#000" d="${path}"/></svg>`;
}

export const vpnAdded: VpnPeerAdded = {
  peer: { id: "p5", name: "Cara's phone", publicKey: "d", address: "10.77.0.5", created: now, device: null },
  config,
  qrSvg: pattern(),
};
