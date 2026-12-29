import test from "node:test";
import assert from "node:assert/strict";
import {
  isCloudAuthError,
  installedAppPools,
  isReplicationJobFailing,
  snapshotAccess,
  snapshotKeep,
} from "../src/lib/backups/model.ts";
import { changed, items, places, snapshotState, verdict } from "../src/lib/backups/overview.ts";

const DAY = 86400;

test("isCloudAuthError identifies expired keys and 401/403 responses", () => {
  assert.equal(isCloudAuthError("Key expired (401): application key rejected"), true);
  assert.equal(isCloudAuthError("HTTP 403 Forbidden: InvalidAccessKeyId"), true);
  assert.equal(isCloudAuthError("Permission denied (publickey)"), true);
  assert.equal(isCloudAuthError("connection timed out"), false);
  assert.equal(isCloudAuthError(""), false);
});

test("a folder without a schedule gets suggested numbers, a scheduled one keeps its own", () => {
  assert.deepEqual(snapshotKeep({ hourly: 0, daily: 0, weekly: 0, monthly: 0 }), { hourly: "24", daily: "7", weekly: "4", monthly: "6" });
  assert.deepEqual(snapshotKeep({ hourly: 0, daily: 3, weekly: 0, monthly: 0 }), { hourly: "0", daily: "3", weekly: "0", monthly: "0" });
});

test("a Smart Pool folder with a schedule counts, and shows when it is overdue", () => {
  const smart = (createdAt) => [
    { folder: { snapshotPolicy: { hourly: 0, daily: 7, weekly: 0, monthly: 0 }, history: [{ name: "a", createdAt, automatic: ["daily"] }, { name: "b", createdAt: 100 * DAY }] } },
  ];
  assert.deepEqual(snapshotState(null, {}, smart(99 * DAY), 100 * DAY), { state: "on", covered: 1, total: 1, often: "daily" });
  assert.equal(snapshotState(null, {}, smart(97 * DAY), 100 * DAY).state, "overdue");
});

test("isReplicationJobFailing detects interrupted transfers and failed history", () => {
  const base = {
    id: "j1",
    peer: "p1",
    source: { dataset: "tank/photos", raw: true },
    enabled: true,
    status: "Transfer interrupted. Check the link, storage and receiver grant.",
    cron: "0 4 * * *",
    zone: "UTC",
    lastSuccess: null,
    nextRun: 0,
    missed: null,
    pinned: 0,
    retiring: 0,
    fencePending: false,
  };
  assert.equal(isReplicationJobFailing(base), true);
  assert.equal(
    isReplicationJobFailing({
      ...base,
      status: "Up to date",
      history: [{ at: 1000, result: "failed", bytes: null, error: "link closed" }],
    }),
    true,
  );
  assert.equal(
    isReplicationJobFailing({
      ...base,
      status: "Up to date",
      history: [{ at: 1000, result: "success", bytes: 4096, error: null }],
    }),
    false,
  );
});

test("the page is only green after a fresh backup of everything chosen, away from the server's own disks", () => {
  const now = 1_800_000_000;
  const usb = { path: "/srv/enzimos-mounts/usb", name: "usb", disk: true, total: 2, free: 1 };
  const sources = [{ id: "share:photos", path: "/srv/pools/tank/photos" }, { id: "app:notes", path: "/srv/pools/tank/apps/notes", name: "Notes" }];
  const fresh = { config: now - 60, "share:photos": now - 60, "app:notes": now - 60 };
  const look = ({ endpoint = "/srv/enzimos-mounts/usb/server-backup", policy, connected = [usb], ...extra } = {}) => {
    const dest = { id: "default", plan: { kind: "local", endpoint, policy: { all: true, except: [], sources: [], keep: 14, limit: 0, hour: 3, ...policy } }, last: now - 60, saved: fresh, ...extra };
    const all = places({ destinations: [dest] }, connected);
    const list = items(all, sources, now);
    return { all, list, said: verdict(all, list, now) };
  };
  assert.deepEqual(look().said, { kind: "ok", all: true });
  assert.deepEqual(look({ policy: { except: ["app:notes"] } }).said, { kind: "ok", all: false });
  const hidden = { all: true, except: ["folder:tank/photos"], sources: [] };
  assert.equal(look({ policy: hidden }).list.find((i) => i.id === "share:photos").state, "out");
  assert.deepEqual(changed(hidden, ["share:photos"], [], sources).except, []);
  assert.deepEqual(look({ policy: { except: ["vm:away"] } }).said, { kind: "ok", all: false });
  assert.equal(look({ endpoint: "/srv/pools/safe/server-backup", connected: [{ ...usb, path: "/srv/pools/safe", disk: false }] }).said.kind, "same");
  assert.equal(look({ policy: { hour: null } }).said.kind, "manual");
  assert.equal(look({ connected: [] }).said.kind, "failed");
  assert.equal(look({ job: { action: "backup", done: true, error: "No space left" } }).said.place.error, "No space left");
  assert.equal(look({ job: { action: "try", done: true, error: "Offline" } }).said.kind, "ok");
  assert.equal(look({ tried: { at: now, badCount: 1, bad: ["Photos: a.jpg"] } }).said.kind, "damaged");
  assert.equal(look({ tried: { at: now, error: "Restic failed" } }).said.kind, "untried");

  const old = look({ connected: [], saved: { "share:photos": now - 5 * DAY } }).said;
  assert.deepEqual([old.kind, old.days, old.place.gone], ["old", 5, true]);
  assert.deepEqual(look({ saved: { ...fresh, "app:notes": undefined } }).said, { kind: "waiting", names: ["Notes"] });

  // A pool that is kept locked is no failure, but the page doesn't say "everything".
  const asleep = look({ history: [{ endedAt: now - 60, result: "success", locked: [{ id: "pool:safe", name: "safe" }] }] });
  assert.deepEqual(asleep.said, { kind: "ok", all: false });
  assert.equal(asleep.list.find((i) => i.id === "pool:safe").state, "locked");
  assert.equal(look({ unsound: now - 9 * DAY }).said.kind, "unsound");

  const gone = { id: "smart:7", name: "Films" };
  const { all, list, said } = look({ last: null, history: [{ endedAt: now - 60, result: "partial", missed: [gone] }] });
  assert.equal(all[0].last, now - 60);
  assert.deepEqual(said, { kind: "missed", names: ["Films"] });
  assert.equal(list.find((i) => i.id === "smart:7").state, "missed");
  assert.deepEqual(changed({ all: true, except: ["app:notes"], sources: [] }, ["app:notes"], ["smart:7"], [...sources, { ...gone, path: "" }]).except, ["smart:7"]);
});

test("snapshot guidance distinguishes missing access, unavailable storage and disk recovery", () => {
  const folder = { share: null, history: [{ name: "manual" }] };
  assert.equal(snapshotAccess(folder, true, true, false), null);
  assert.equal(snapshotAccess(folder, false, true, false), "smart-history-private");
  assert.equal(snapshotAccess(folder, false, false, false), "smart-history-unavailable");
  assert.equal(snapshotAccess(folder, false, true, true), "smart-history-unavailable");
  assert.equal(snapshotAccess({ ...folder, editingHold: "diskMissing" }, false, true, false), "smart-history-unavailable");
  assert.equal(snapshotAccess({ ...folder, recovery: { connected: true } }, false, false, true), "smart-history-copy");
});

test("restore follows the installation even when the catalogue lists the app first", () => {
  const pools = installedAppPools([{ id: "tools" }, { id: "removed" }, { id: "tools", dataset: "second/app-tools" }]);
  assert.deepEqual(pools, { "app:tools": "second" });
});
