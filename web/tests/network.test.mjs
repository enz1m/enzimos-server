import test from "node:test";
import assert from "node:assert/strict";
import {
  appAccessUrl,
  appExposure,
  appExposureChanges,
  buildTrafficPath,
  certDaysRemaining,
  certStatusSummary,
  describeNetworkRefusal,
  editableInterfaces,
  exposureTarget,
  isCustomControlUrl,
  applyStaticLeaseDefaults,
  missingPrimaryGateway,
  primaryInterface,
  reachabilityVerdict,
  trafficSeries,
  validateControlUrl,
} from "../src/lib/network/network.ts";

const NOW = 1_760_000_000;

test("app exposure maps, computes mutations, and handles public+tailnet downgrade", () => {
  const home = { id: "syncthing", name: "Syncthing", running: true, port: 8384, public: false, tailnet: false };
  const tail = { id: "vaultwarden", name: "Vaultwarden", running: true, port: 8222, public: false, tailnet: true };
  const pub = { id: "immich", name: "Immich", running: true, port: 2283, public: true, tailnet: false };
  const both = { id: "jellyfin", name: "Jellyfin", running: true, port: 8096, public: true, tailnet: true };

  assert.equal(appExposure(home), "home");
  assert.equal(appExposure(tail), "tailscale");
  assert.equal(appExposure(pub), "public");
  assert.equal(appExposure(both), "public");

  assert.equal(exposureTarget("home"), "home");
  assert.equal(exposureTarget("tailscale"), "tailnet");
  assert.equal(exposureTarget("public"), "public");

  // Clicking Public HTTPS on an app that has both public and tailnet still
  // reports a non-empty diff so the UI can remove the Tailscale grant.
  assert.deepEqual(appExposureChanges(both, "public"), [{ action: "tailnet", enabled: false }]);
  assert.deepEqual(appExposureChanges(pub, "public"), []);

  assert.deepEqual(appExposureChanges(home, "public"), [{ action: "public", enabled: true }]);
  assert.deepEqual(appExposureChanges(tail, "public"), [
    { action: "public", enabled: true },
    { action: "tailnet", enabled: false },
  ]);
  assert.deepEqual(appExposureChanges(pub, "tailscale"), [
    { action: "tailnet", enabled: true },
    { action: "public", enabled: false },
  ]);
  assert.deepEqual(appExposureChanges(both, "home"), [
    { action: "public", enabled: false },
    { action: "tailnet", enabled: false },
  ]);

  assert.equal(appAccessUrl(pub, "home.example.com", "100.92.14.8"), "https://immich.home.example.com");
  assert.equal(appAccessUrl(tail, "home.example.com", "100.92.14.8"), "http://100.92.14.8:8222");
  assert.equal(appAccessUrl(home, "home.example.com", "100.92.14.8"), null);
  assert.equal(appAccessUrl({ ...pub, running: false }, "home.example.com", "100.92.14.8"), null);
});

test("Headscale control URL validation and refusal messages", () => {
  assert.equal(validateControlUrl("https://control.example.com:8443"), "https://control.example.com:8443");
  assert.equal(validateControlUrl("https://control.example.com/"), "https://control.example.com");
  assert.equal(validateControlUrl("http://control.example.com"), null);
  assert.equal(validateControlUrl("https://user:pass@control.example.com"), null);
  assert.equal(validateControlUrl("https://control.example.com/path"), null);
  assert.equal(validateControlUrl("https://control.example.com?a=1"), null);
  assert.equal(validateControlUrl("https://control.example.com#frag"), null);

  assert.equal(isCustomControlUrl("https://login.tailscale.com"), false);
  assert.equal(isCustomControlUrl("https://control.example.com:8443"), true);

  const fallback = (e) => (e && typeof e.message === "string" ? e.message : String(e));
  assert.match(
    describeNetworkRefusal({ status: 400, code: "certificate-required", message: "missing cert" }, fallback),
    /wildcard certificate/i,
  );
  assert.match(
    describeNetworkRefusal({ status: 400, code: "logout-failed", message: "timed out" }, fallback),
    /log out/i,
  );
  assert.equal(
    describeNetworkRefusal(
      { status: 400, code: "management-link", message: "Cannot turn off Wi-Fi while managing the server over it." },
      fallback,
    ),
    "Cannot turn off Wi-Fi while managing the server over it.",
  );
});

test("certificate summary reports days remaining, pending, failed, and private CA states", () => {
  assert.equal(certDaysRemaining(NOW + 40 * 86400, NOW), 40);
  const active = certStatusSummary(
    {
      wildcard: true,
      wildcardActive: true,
      ddns: true,
      dns: { checked: NOW - 60, address: "203.0.113.42", failed: false },
      domain: "home.example.com",
      active: "home.example.com",
      expires: NOW + 40 * 86400,
      http: false,
      method: "cloudflare",
      failed: false,
      busy: false,
      nextRetry: 0,
    },
    NOW,
  );
  assert.equal(active.tone, "success");
  assert.equal(active.badge, "40d");
  assert.equal(active.domain, "*.home.example.com");
  assert.match(active.detail, /Cloudflare DNS/);
  assert.match(active.detail, /DDNS active/);

  const privateCa = certStatusSummary(null, NOW);
  assert.equal(privateCa.tone, "neutral");
  assert.equal(privateCa.active, false);
});

test("reachability verdict separates cert readiness from tunnels and preserves running WireGuard", () => {
  const net = {
    hostname: "tower",
    interfaces: [
      {
        name: "eno1",
        kind: "ethernet",
        state: "connected",
        mac: "52:54:00:12:34:56",
        mtu: 1500,
        speedMbps: 1000,
        carrier: true,
        addresses: ["192.168.1.20/24"],
        gateway4: "192.168.1.1",
        gateway6: "",
        dns: [],
        portOf: "",
        ports: [],
        vlan: null,
        primary: true,
        managed: false,
        profile: {
          uuid: "u1",
          id: "Wired",
          kind: "802-3-ethernet",
          master: "",
          ipv4Method: "auto",
          ipv4Addresses: [],
          ipv4Gateway: "",
          ipv4Dns: [],
          ipv6Method: "auto",
          ipv6Addresses: [],
          ipv6Gateway: "",
          mac: "",
        },
      },
    ],
    bridges: [],
    pending: null,
  };

  assert.equal(primaryInterface(net.interfaces)?.name, "eno1");
  assert.deepEqual(editableInterfaces(net.interfaces).map((i) => i.name), ["eno1"]);

  // Certificate alone without remote tunnel does not claim confirmed outside access.
  const certOnly = reachabilityVerdict(
    net,
    null,
    {
      wildcard: true,
      wildcardActive: true,
      ddns: true,
      dns: { checked: NOW - 60, address: "203.0.113.42", failed: false },
      domain: "home.example.com",
      active: "home.example.com",
      expires: NOW + 40 * 86400,
      http: false,
      method: "cloudflare",
      failed: false,
      busy: false,
      nextRetry: 0,
    },
    null,
    NOW,
  );
  assert.equal(certOnly.tone, "warning");
  assert.match(certOnly.title, /HTTPS certificate ready/);

  // Waiting Tailscale must not hide a running WireGuard VPN.
  const waitingTailscaleWithVpn = reachabilityVerdict(
    net,
    { enabled: true, status: "NeedsLogin", login: "https://login.tailscale.com/a/123", qr: null, ip: null, domain: null, apps: [] },
    null,
    {
      enabled: true,
      running: true,
      endpoint: "home.example.net",
      port: 51820,
      lanAccess: true,
      subnet: "10.77.0.0/24",
      serverAddress: "10.77.0.1",
      publicKey: "k",
      lanSubnets: [],
      peers: [{ id: "p1", name: "Phone", publicKey: "a", address: "10.77.0.2", created: NOW, device: null }],
    },
    NOW,
  );
  assert.equal(waitingTailscaleWithVpn.tone, "success");
  assert.equal(waitingTailscaleWithVpn.remoteKind, "wireguard");
  assert.equal(waitingTailscaleWithVpn.remoteLabel, "WireGuard");

  // Tailscale with custom Headscale URL and peerCount.
  const headscale = reachabilityVerdict(
    net,
    {
      enabled: true,
      status: "Running",
      login: null,
      qr: null,
      ip: "100.92.14.8",
      domain: "home.example.com",
      controlUrl: "https://control.example.com:8443",
      peerCount: 4,
      peers: [],
      apps: [],
    },
    null,
    null,
    NOW,
  );
  assert.equal(headscale.tone, "success");
  assert.equal(headscale.remoteKind, "tailscale");
  assert.equal(headscale.remoteLabel, "Headscale");
  assert.equal(headscale.remoteDetail, "4 devices");
});

test("traffic series extracts RX/TX and generates valid SVG paths", () => {
  const samples = [
    { at: NOW - 7200, "Receive B/s": 10_000_000, "Transmit B/s": 4_000_000 },
    { at: NOW - 3600, "Receive B/s": 30_000_000, "Transmit B/s": 12_000_000 },
    { at: NOW, "Receive B/s": 20_000_000, "Transmit B/s": 8_000_000 },
  ];
  const s = trafficSeries(samples, null);
  assert.equal(s.hasHistory, true);
  assert.equal(s.currentRx, 20_000_000);
  assert.equal(s.currentTx, 8_000_000);
  const path = buildTrafficPath(s.rx, s.maxBytes, 300, 80);
  assert.ok(path.line.startsWith("M "));
  assert.ok(path.area.endsWith("Z"));
});

test("NetBird exposure uses its own address and replaces other grants", () => {
  const app = { id: "demo", port: 9000, running: true, public: false, tailnet: false, netbird: true };
  assert.equal(appExposure(app), "netbird");
  assert.equal(exposureTarget("netbird"), "netbird");
  assert.deepEqual(appExposureChanges(app, "netbird"), []);
  assert.deepEqual(appExposureChanges(app, "home"), [{ action: "netbird", enabled: false }]);
  assert.equal(appAccessUrl(app, null, "100.64.1.1"), null);
  assert.equal(appAccessUrl(app, null, "100.64.1.1", "100.70.1.1"), "http://100.70.1.1:9000");
  assert.equal(reachabilityVerdict(null, { netbird: { status: "Running", ip: "100.70.1.1", controlUrl: "https://api.netbird.io" } }).remoteKind, "netbird");
});

test("applyStaticLeaseDefaults pre-fills gateway and DNS from active DHCP lease", () => {
  const filled = applyStaticLeaseDefaults(
    { v4: "auto", address: "10.0.2.15/24", gateway: "", dns: "" },
    { addresses: ["10.0.2.15/24"], gateway4: "10.0.2.2", dns: ["10.0.2.3", "1.1.1.1"] },
  );
  assert.equal(filled.v4, "manual");
  assert.equal(filled.address, "10.0.2.15/24");
  assert.equal(filled.gateway, "10.0.2.2");
  assert.equal(filled.dns, "10.0.2.3, 1.1.1.1");

  // Preserves user-supplied values if already entered.
  const kept = applyStaticLeaseDefaults(
    { v4: "auto", address: "192.168.1.50/24", gateway: "192.168.1.1", dns: "9.9.9.9" },
    { addresses: ["10.0.2.15/24"], gateway4: "10.0.2.2", dns: ["10.0.2.3"] },
  );
  assert.equal(kept.gateway, "192.168.1.1");
  assert.equal(kept.dns, "9.9.9.9");
});

test("missingPrimaryGateway flags empty gateway on primary static interface only", () => {
  assert.equal(missingPrimaryGateway({ primary: true }, { v4: "manual", gateway: "" }), true);
  assert.equal(missingPrimaryGateway({ primary: true }, { v4: "manual", gateway: "10.0.2.2" }), false);
  assert.equal(missingPrimaryGateway({ primary: true }, { v4: "auto", gateway: "" }), false);
  assert.equal(missingPrimaryGateway({ primary: false }, { v4: "manual", gateway: "" }), false);
});
