import test from "node:test";
import assert from "node:assert/strict";
import {
  advancedConfigToDraft,
  emptyAdvancedDraft,
  sameAppVersion,
  validateAdvancedDraft,
  validateInstallOverrides,
} from "../src/lib/apps/apps.ts";

test("install overrides validate explicit values and leave blank fields to the server", () => {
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

test("a wrong app setting is reported at its own field and tab", () => {
  const draft = emptyAdvancedDraft();
  draft.memoryMb = 1;
  const { errors, fields, tabs } = validateAdvancedDraft(draft, { usedPorts: [], hostNetworkAllowed: false });
  assert.equal(errors.length, 1);
  assert.deepEqual(fields, { memory: errors[0] });
  assert.deepEqual(tabs, { resources: errors[0] });
});

test("a pinned image shows its tag and keeps its version until asked for a newer one", () => {
  const image = `docker.io/org/app:latest@sha256:${"a".repeat(64)}`;
  const draft = advancedConfigToDraft({ image });
  const saved = (d) => validateAdvancedDraft(d, { usedPorts: [] }).config.image;
  assert.equal(draft.image, "docker.io/org/app:latest");
  assert.equal(saved(draft), image);
  assert.equal(saved({ ...draft, imagePinned: "" }), "docker.io/org/app:latest");
  assert.equal(saved({ ...draft, image: "docker.io/org/app:2" }), "docker.io/org/app:2");
});

test("setup updates require matching visible app versions", () => {
  assert.equal(sameAppVersion("2.5.13", "2.5.13 "), true);
  assert.equal(sameAppVersion("2.5.13", "2.5.14"), false);
  assert.equal(sameAppVersion("abcdef123456", "abcdef123456"), false);
});
