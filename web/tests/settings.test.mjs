import { tabScrollEdges } from "../src/lib/settings/settings.ts";
import test from "node:test";
import assert from "node:assert/strict";
import {
  canConfirmFactoryReset,
  canStartUpsSelfTest,
  computeTabBadges,
  formatPoolSafetySummary,
  formatUptimeShort,
  isUpdateAvailable,
  localeDisplayName,
  nextScheduledInstant,
  parseSettingsTab,
  searchSettings,
} from "../src/lib/settings/settings.ts";

test("parseSettingsTab maps canonical and legacy tab names", () => {
  assert.equal(parseSettingsTab("system"), "system");
  assert.equal(parseSettingsTab("general"), "system");
  assert.equal(parseSettingsTab("updates"), "system");
  assert.equal(parseSettingsTab("alerts"), "alerts");
  assert.equal(parseSettingsTab("notifications"), "alerts");
  assert.equal(parseSettingsTab("ups"), "alerts");
  assert.equal(parseSettingsTab("security"), "security");
  assert.equal(parseSettingsTab("access"), "security");
  assert.equal(parseSettingsTab("tpm"), "security");
  assert.equal(parseSettingsTab("power"), "power");
  assert.equal(parseSettingsTab("smart"), "power");
  assert.equal(parseSettingsTab("backup"), "backup");
  assert.equal(parseSettingsTab("maintenance"), "backup");
  assert.equal(parseSettingsTab("reset"), "backup");
  assert.equal(parseSettingsTab("unknown"), null);
  assert.equal(parseSettingsTab(null), null);
});

test("searchSettings finds settings across tabs and flags factory reset", () => {
  const id = (k) => k;
  const resetMatches = searchSettings("reset", id);
  assert.ok(resetMatches.some((m) => m.id === "factory-reset" && m.armReset === true && m.tab === "backup"));

  const ntfyMatches = searchSettings("ntfy", id);
  assert.deepEqual(
    ntfyMatches.map((m) => m.id),
    ["notifications"],
  );

  const tpmMatches = searchSettings("tpm sealed", id);
  assert.deepEqual(
    tpmMatches.map((m) => m.id),
    ["tpm"],
  );

  const scrubMatches = searchSettings("scrub", id);
  assert.deepEqual(
    scrubMatches.map((m) => m.id),
    ["smart-scrub"],
  );

  assert.deepEqual(searchSettings("   ", id), []);
  assert.deepEqual(searchSettings("nonexistent-xyz-setting", id), []);
});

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

test("formatPoolSafetySummary, formatUptimeShort, and localeDisplayName format cleanly", () => {
  assert.equal(formatPoolSafetySummary([]), "Storage pools stay intact.");
  assert.equal(formatPoolSafetySummary([{ name: "tank" }]), "Pool tank stays intact.");
  assert.equal(formatPoolSafetySummary([{ name: "tank" }, { name: "cold" }]), "Pools tank, cold stay intact.");
  assert.equal(formatUptimeShort(18 * 86400 + 6 * 3600), "18d 6h");
  assert.equal(formatUptimeShort(3 * 3600 + 25 * 60), "3h 25m");
  assert.equal(formatUptimeShort(14 * 60), "14m");
  assert.equal(formatUptimeShort(null), "");
  assert.equal(localeDisplayName("en"), "English");
  assert.equal(localeDisplayName("ja"), "日本語 (Japanese)");
  assert.equal(localeDisplayName("zh-hans"), "简体中文 (Simplified Chinese)");
  assert.equal(localeDisplayName("zh-Hans"), "简体中文 (Simplified Chinese)");
});

test("searchSettings attaches disclosure expand hints for collapsed sections", () => {
  const id = (k) => k;
  assert.equal(searchSettings("oidc", id)[0]?.expand, "access");
  assert.equal(searchSettings("ports", id)[0]?.expand, "services");
  assert.equal(searchSettings("sensors", id)[0]?.expand, "sensors");
  assert.equal(searchSettings("backblaze", id)[0]?.expand, "cloud");
});

test("nextScheduledInstant returns a future timestamp within the 25h backend window", () => {
  const now = new Date(2026, 11, 20, 14, 0, 0).getTime();
  const tonight = nextScheduledInstant("03:30", now);
  const delta = tonight - Math.floor(now / 1000);
  assert.ok(delta > 60 && delta <= 25 * 3600);
  assert.equal(new Date(tonight * 1000).getHours(), 3);
  assert.equal(new Date(tonight * 1000).getMinutes(), 30);

  const laterToday = nextScheduledInstant("22:15", now);
  assert.equal(new Date(laterToday * 1000).getDate(), 20);
  assert.equal(new Date(laterToday * 1000).getHours(), 22);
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

import { AGENT_FIELDS, AGENT_KINDS, buildAgentConfig } from "../src/lib/settings/notifications.ts";

test("buildAgentConfig initializes every field for all notification service kinds", () => {
  for (const kind of AGENT_KINDS) {
    const cfg = buildAgentConfig(kind);
    const expectedKeys = AGENT_FIELDS[kind].map((f) => f.key);
    assert.deepEqual(Object.keys(cfg), expectedKeys);
    for (const f of AGENT_FIELDS[kind]) {
      assert.equal(typeof cfg[f.key], "string");
      if (f.options) {
        assert.equal(cfg[f.key], f.options[0]);
      } else {
        assert.equal(cfg[f.key], "");
      }
    }
  }

  const saved = buildAgentConfig("webhook", { url: "https://example.com/hook" });
  assert.deepEqual(saved, { url: "https://example.com/hook", secret: "" });

  const smtp = buildAgentConfig("smtp", { host: "mail.example.com", security: "tls" });
  assert.equal(smtp.host, "mail.example.com");
  assert.equal(smtp.security, "tls");
  assert.equal(smtp.password, "");
});

test("tabScrollEdges detects left and right overflow fades for scrollable tab strips", () => {
  assert.deepEqual(tabScrollEdges(0, 768, 700), { left: false, right: false });
  assert.deepEqual(tabScrollEdges(0, 360, 720), { left: false, right: true });
  assert.deepEqual(tabScrollEdges(120, 360, 720), { left: true, right: true });
  assert.deepEqual(tabScrollEdges(360, 360, 720), { left: true, right: false });
});
