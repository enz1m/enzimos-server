import test from "node:test";
import assert from "node:assert/strict";
import {
  appAccessUrl,
  appExposure,
  appExposureChanges,
  describeNetworkRefusal,
  exposureTarget,
  isCustomControlUrl,
  reachabilityVerdict,
  validateControlUrl,
} from "../src/lib/network/network.ts";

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
  const key = (k) => k;
  assert.match(
    describeNetworkRefusal({ status: 400, code: "certificate-required", message: "missing cert" }, fallback, key),
    /^net-cert-required$/,
  );
  assert.match(
    describeNetworkRefusal({ status: 400, code: "logout-failed", message: "timed out" }, fallback, key),
    /^net-logout-failed$/,
  );
  assert.equal(
    describeNetworkRefusal(
      { status: 400, code: "management-link", message: "Cannot turn off Wi-Fi while managing the server over it." },
      fallback,
      key,
    ),
    "Cannot turn off Wi-Fi while managing the server over it.",
  );
});

test("NetBird exposure uses its own address and replaces other grants", () => {
  const app = { id: "demo", port: 9000, running: true, public: false, tailnet: false, netbird: true };
  assert.equal(appExposure(app), "netbird");
  assert.equal(exposureTarget("netbird"), "netbird");
  assert.deepEqual(appExposureChanges(app, "netbird"), []);
  assert.deepEqual(appExposureChanges(app, "home"), [{ action: "netbird", enabled: false }]);
  assert.equal(appAccessUrl(app, null, "100.64.1.1"), null);
  assert.equal(appAccessUrl(app, null, "100.64.1.1", "100.70.1.1"), "http://100.70.1.1:9000");
  assert.equal(reachabilityVerdict(null, { netbird: { status: "Running", ip: "100.70.1.1", controlUrl: "https://api.netbird.io" } }, null, null, (k) => k).remoteKind, "netbird");
});

test("an unanswered router overrides a connected link on both screens", () => {
  const net = { interfaces: [{ primary: true, state: "connected", addresses: ["192.168.3.8/24"] }], routerReachable: false };
  const verdict = reachabilityVerdict(net, null, null, null, (key) => key);
  assert.equal(verdict.title, "net-no-router");
  assert.equal(verdict.compactTitle, verdict.title);
  assert.equal(verdict.tone, "error");
});
