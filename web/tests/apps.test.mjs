import test from "node:test";
import assert from "node:assert/strict";
import {
  advancedConfigToDraft,
  emptyAdvancedDraft,
  extractAppSeries,
  featuredApp,
  shownVersion,
  filterCatalogue,
  filterInstalled,
  suggestShareForStorage,
  availableMediaPresets,
  claimedTemplateMountTargets,
  validateAdvancedDraft,
  validateInstallOverrides,
} from "../src/lib/apps/apps.ts";

const installed = [
  { id: "jellyfin", name: "Jellyfin", version: "12.3", status: "running", dataset: "tank/app-jellyfin", update: "12.4", gpu: true, storage: [], updateExpansions: [], manualMigrations: false, hasIcon: true },
  { id: "vaultwarden", name: "Vaultwarden", version: "1.37.5", status: "running", dataset: "tank/app-vaultwarden", gpu: false, storage: [], updateExpansions: [], manualMigrations: false, hasIcon: true },
  { id: "uptime-kuma", name: "Uptime Kuma", version: "2", status: "unhealthy", dataset: "tank/app-uptime-kuma", gpu: false, storage: [], updateExpansions: [], manualMigrations: false, hasIcon: true },
  { id: "syncthing", name: "Syncthing", version: "2.2.0", status: "stopped", dataset: "tank/app-syncthing", gpu: false, storage: [], updateExpansions: [], manualMigrations: false, hasIcon: true },
];

const catalogue = [
  { id: "immich", name: "Immich", version: "3.4.2", summary: "Photos and videos", categories: ["photos"], license: "AGPL-3.0", hasIcon: true, manualMigrations: true, permissions: { storage: [], gpu: "optional", hostNetwork: false, lanPorts: [], capabilities: [], ai: true } },
  { id: "jellyfin", name: "Jellyfin", version: "12.4", summary: "Films and music", categories: ["media"], license: "GPL-2.0", hasIcon: true, manualMigrations: false, permissions: { storage: [], gpu: "optional", hostNetwork: false, lanPorts: [], capabilities: [], ai: false } },
  { id: "home-assistant", name: "Home Assistant", version: "2026.12", summary: "Smart home", categories: ["home"], license: "Apache-2.0", hasIcon: true, manualMigrations: false, permissions: { storage: [], gpu: "none", hostNetwork: false, lanPorts: [], capabilities: [], ai: false } },
];

test("filterInstalled filters by status, updates, issues, and query", () => {
  assert.equal(filterInstalled(installed, "", "all").length, 4);
  assert.deepEqual(filterInstalled(installed, "", "running").map((a) => a.id), ["jellyfin", "vaultwarden"]);
  assert.deepEqual(filterInstalled(installed, "", "updates").map((a) => a.id), ["jellyfin"]);
  assert.deepEqual(filterInstalled(installed, "", "issues").map((a) => a.id), ["uptime-kuma"]);
  assert.deepEqual(filterInstalled(installed, "kuma", "all").map((a) => a.id), ["uptime-kuma"]);
});

test("filterCatalogue and featuredApp pick uninstalled spotlight", () => {
  assert.deepEqual(filterCatalogue(catalogue, "", "photos").map((a) => a.id), ["immich"]);
  assert.deepEqual(filterCatalogue(catalogue, "smart", "all").map((a) => a.id), ["home-assistant"]);
  assert.equal(featuredApp(catalogue, new Set(["immich"]))?.id, "jellyfin");
  assert.equal(featuredApp(catalogue, new Set())?.id, "immich");
});

test("validateInstallOverrides checks ports, memory, and env vars", () => {
  const ok = validateInstallOverrides({
    webPort: 8097,
    memoryMb: 2048,
    envRows: [{ key: "TZ", value: "Europe/Dublin" }],
    usedPorts: [8096, 2283],
  });
  assert.equal(ok.valid, true);
  assert.equal(ok.webPort, 8097);
  assert.equal(ok.memoryMb, 2048);
  assert.deepEqual(ok.env, { TZ: "Europe/Dublin" });

  const conflict = validateInstallOverrides({
    webPort: 2283,
    memoryMb: 32,
    envRows: [
      { key: "PATH", value: "/tmp" },
      { key: "1BAD", value: "x" },
    ],
    usedPorts: [2283],
  });
  assert.equal(conflict.valid, false);
  assert.match(conflict.portError, /already used/);
  assert.match(conflict.memoryError, /64/);
  assert.match(conflict.envErrors[0], /cannot be overridden/);
  assert.match(conflict.envErrors[1], /Start with A–Z/);
});

test("blank overrides leave host port assignment and memory to the server", () => {
  const options = { usedPorts: [8080], lanPorts: ["2222/tcp"], envRows: [] };
  const blank = validateInstallOverrides(options);
  assert.equal(blank.valid, true);
  assert.equal(blank.webPort, undefined);
  assert.equal(blank.memoryMb, undefined);
  for (const webPort of [80, 2222, 5353, 8080, 65536, 1024.5]) {
    assert.equal(validateInstallOverrides({ ...options, webPort }).valid, false);
  }
  for (const memoryMb of [64, 65, 65536]) {
    assert.equal(validateInstallOverrides({ ...options, memoryMb }).valid, true);
  }
  assert.equal(validateInstallOverrides({ ...options, memoryMb: 65537 }).valid, false);
});

test("environment overrides enforce name, count and UTF-8 byte limits", () => {
  const valid = (envRows) => validateInstallOverrides({ envRows, usedPorts: [] }).valid;
  for (const key of ["lower", "_KEY", "K".repeat(65), "DOCKER_HOST", "UID", "GID", "PUID", "PGID", "AI_TOKEN", "AI_URL"]) {
    assert.equal(valid([{ key, value: "x" }]), false, key);
  }
  assert.equal(valid([{ key: "K".repeat(64), value: "é".repeat(1024) }]), true);
  for (const value of ["é".repeat(1025), "a\0b", "a\rb", "a\nb"]) {
    assert.equal(valid([{ key: "KEY", value }]), false);
  }
  const rows = Array.from({ length: 32 }, (_, i) => ({ key: `VAR_${i}`, value: "" }));
  assert.equal(valid(rows), true);
  assert.equal(valid([...rows, { key: "EXTRA", value: "" }]), false);
});

test("extractAppSeries extracts CPU, RAM, Net, and Disk sparkline series", () => {
  const series = extractAppSeries([
    { at: 1000, "CPU %": 12.5, "RAM B": 500_000_000, "RAM capacity B": 4_000_000_000, "Net RX B": 1000, "Net TX B": 500, "Disk Read B": 2000, "Disk Write B": 1000 },
    { at: 1300, "CPU %": 25.0, "RAM B": 750_000_000, "RAM capacity B": 4_000_000_000, "Net RX B": 3000, "Net TX B": 1000, "Disk Read B": 4000, "Disk Write B": 2000 },
  ]);
  assert.deepEqual(series.cpu, [12.5, 25.0]);
  assert.equal(series.latestCpu, 25.0);
  assert.equal(series.peakCpu, 25.0);
  assert.equal(series.latestRam, 750_000_000);
  assert.equal(series.ramLimit, 4_000_000_000);
  assert.deepEqual(series.net, [1500, 4000]);
  assert.deepEqual(series.disk, [3000, 6000]);
});

test("suggestShareForStorage matches existing shares or suggests one-click creation", () => {
  const shares = [
    { name: "downloads", path: "/srv/enzimos/tank/downloads", source: "tank/downloads", readOnly: false, access: [], recycleDays: 0 },
    { name: "archive", path: "/srv/enzimos/tank/archive", source: "tank/archive", readOnly: true, access: [], recycleDays: 0 },
  ];
  assert.deepEqual(
    suggestShareForStorage({ key: "downloads", kind: "share", access: "rw", label: "Downloads", suggestedShare: "downloads" }, shares),
    { value: "downloads" },
  );
  assert.deepEqual(
    suggestShareForStorage({ key: "media", kind: "share", access: "rw", label: "Movies", suggestedShare: "movies" }, shares),
    { value: "movies", create: "movies" },
  );
});

test("validateAdvancedDraft validates Docker overrides and enforces policy", () => {
  const draft = emptyAdvancedDraft();
  draft.webPort = 7879;
  draft.cpus = "2.5";
  draft.memoryMb = 2048;
  draft.restartPolicy = "always";
  draft.uid = 1000;
  draft.gid = 1000;
  draft.extraMounts = [{ sourceKind: "share", source: "movies", subpath: "", target: "/movies", readOnly: false }];
  draft.ports = [{ hostPort: "6889", containerPort: "6881", protocol: "tcp", bind: "lan" }];
  draft.labelRows = [{ key: "com.example.role", value: "media" }];
  draft.image = "lscr.io/linuxserver/radarr:5.15.1";
  const ok = validateAdvancedDraft(draft, { usedPorts: [8080], hostNetworkAllowed: false, vpnApps: ["gluetun"] });
  assert.equal(ok.valid, true, ok.errors.join("; "));
  assert.equal(ok.config.cpuMillicores, 2500);
  assert.equal(ok.config.restartPolicy, "always");
  assert.deepEqual(ok.config.labels, { "com.example.role": "media" });

  // Round-trip draft conversion
  const round = advancedConfigToDraft(ok.config);
  assert.equal(round.webPort, 7879);
  assert.equal(round.cpus, "2.5");
  assert.equal(round.extraMounts[0].target, "/movies");

  // Policy refusals including interpolation escape and webPort/ports collision
  const bad = emptyAdvancedDraft();
  bad.networkMode = "host";
  bad.uid = 0;
  bad.extraDevices = ["/dev/sda"];
  bad.extraMounts = [{ sourceKind: "share", source: "movies", subpath: "${A:-..}", target: "/${X:-etc}", readOnly: true }];
  bad.webPort = 7879;
  bad.ports = [{ hostPort: "7879", containerPort: "9000", protocol: "tcp", bind: "lan" }];
  const res = validateAdvancedDraft(bad, { usedPorts: [], hostNetworkAllowed: false });
  assert.equal(res.valid, false);
  assert.ok(res.errors.some((e) => e.includes("Host networking")));
  assert.ok(res.errors.some((e) => e.includes("PUID")));
  assert.ok(res.errors.some((e) => e.includes("/dev/sda")));
  assert.ok(res.errors.some((e) => e.includes("conflicts with the app's web port")));
});

test("availableMediaPresets excludes container paths already bound by the app template", () => {
  const byTemplate = availableMediaPresets({
    templateMounts: ["/music", "/data"],
    permissions: { storage: [] },
  });
  assert.equal(byTemplate.some((p) => p.target === "/music"), false);
  assert.equal(byTemplate.some((p) => p.target === "/movies"), true);

  const byStorageRole = availableMediaPresets({
    permissions: {
      storage: [{ key: "music", kind: "share", access: "ro", label: "Music", suggestedShare: "music" }],
    },
  });
  assert.equal(byStorageRole.some((p) => p.target === "/music"), false);
  assert.equal(claimedTemplateMountTargets({ templateMounts: ["/tv/"], permissions: { storage: [] } }).has("/tv"), true);
});

test("shownVersion hides digests and keeps real versions", () => {
  assert.equal(shownVersion("a3d8aaa63ed8"), "");
  assert.deepEqual(["2.8.3", "2026.12.2", "main"].map(shownVersion), ["2.8.3", "2026.12.2", "main"]);
});
