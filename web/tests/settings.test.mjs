import test from "node:test";
import assert from "node:assert/strict";
import {
  canConfirmFactoryReset,
  canStartUpsSelfTest,
  computeTabBadges,
  isUpdateAvailable,
} from "../src/lib/settings/settings.ts";

test("computeTabBadges reflects available updates, UPS/alert issues, and boot security", () => {
  const readyUpdate = {
    supported: true,
    checking: false,
    kernel: "6.12.11",
    installed: { channel: "stable", sequence: 142, released: "2026-11-10" },
    lastCheck: {
      at: 1700000000,
      release: { channel: "stable", sequence: 148, released: "2026-12-10" },
      summary: "Security fixes",
      changes: [{ name: "linux", from: "6.12.10", to: "6.12.11" }],
    },
    schedule: { enabled: true, time: "03:30" },
    source: { url: "https://updates.enzim.dev", custom: false },
  };

  assert.equal(isUpdateAvailable(readyUpdate), true);

  const badges = computeTabBadges({
    updates: readyUpdate,
    ups: {
      settings: {
        mode: "usb",
        host: "",
        port: 3493,
        name: "ups",
        user: "",
        passwordSet: false,
        charge: 20,
        runtimeMinutes: 5,
        afterMinutes: 0,
        share: false,
        shareUser: "",
        sharePassword: null,
        devices: [],
      },
      status: { state: "battery", charge: 64, runtimeSeconds: 1140, load: 21, model: "APC", replaceBattery: false },
    },
    agents: [],
    boot: {
      secureBoot: false,
      lockdown: "none",
      encryption: "luks2",
      tpm: true,
      tpmUnlock: "none",
      recoveryKey: true,
      ownerCertificateSha1: null,
    },
  });

  assert.deepEqual(badges, { systemCount: 1, alertsDot: true, securityDot: true });

  const calm = computeTabBadges({
    updates: { ...readyUpdate, lastCheck: { at: 1700000000, summary: "", changes: [] } },
    ups: {
      settings: {
        mode: "usb",
        host: "",
        port: 3493,
        name: "ups",
        user: "",
        passwordSet: false,
        charge: 20,
        runtimeMinutes: 5,
        afterMinutes: 0,
        share: false,
        shareUser: "",
        sharePassword: null,
        devices: [],
      },
      status: { state: "mains", charge: 100, runtimeSeconds: 2520, load: 18, model: "APC", replaceBattery: false },
    },
    agents: [{ id: 1, name: "ntfy", kind: "ntfy", enabled: true, allowLocalNetwork: false, minLevel: "warning", events: ["disks"], config: {}, secretsSet: [] }],
    boot: {
      secureBoot: true,
      lockdown: "integrity",
      encryption: "luks2",
      tpm: true,
      tpmUnlock: "sealed",
      recoveryKey: true,
      ownerCertificateSha1: null,
    },
  });
  assert.deepEqual(calm, { systemCount: 0, alertsDot: false, securityDot: false });
});

test("canConfirmFactoryReset enforces exact hostname, password, and backend support", () => {
  assert.equal(
    canConfirmFactoryReset({
      serverName: "tower",
      typedName: "tower",
      password: "secret",
      backendSupported: true,
      busy: false,
    }),
    true,
  );
  assert.equal(
    canConfirmFactoryReset({
      serverName: "tower",
      typedName: "TOWER",
      password: "secret",
      backendSupported: true,
      busy: false,
    }),
    false,
  );
  assert.equal(
    canConfirmFactoryReset({
      serverName: "tower",
      typedName: "tower",
      password: "",
      backendSupported: true,
      busy: false,
    }),
    false,
  );
  assert.equal(
    canConfirmFactoryReset({
      serverName: "tower",
      typedName: "tower",
      password: "secret",
      backendSupported: false,
      busy: false,
    }),
    false,
  );
  assert.equal(
    canConfirmFactoryReset({
      serverName: "tower",
      typedName: "tower",
      password: "secret",
      backendSupported: true,
      busy: true,
    }),
    false,
  );
});

test("canStartUpsSelfTest requires enabled UPS on mains power and not already testing", () => {
  const base = {
    settings: {
      mode: "usb",
      host: "",
      port: 3493,
      name: "ups",
      user: "",
      passwordSet: false,
      charge: 20,
      runtimeMinutes: 5,
      afterMinutes: 0,
      share: false,
      shareUser: "",
      sharePassword: null,
      devices: [],
    },
    status: { state: "mains", charge: 100, runtimeSeconds: 2400, load: 18, model: "APC", replaceBattery: false, testing: false },
  };
  assert.equal(canStartUpsSelfTest(base), true);
  assert.equal(canStartUpsSelfTest({ ...base, status: { ...base.status, testing: true } }), false);
  assert.equal(canStartUpsSelfTest({ ...base, status: { ...base.status, state: "battery" } }), false);
  assert.equal(canStartUpsSelfTest({ ...base, settings: { ...base.settings, mode: "off" } }), false);
});

