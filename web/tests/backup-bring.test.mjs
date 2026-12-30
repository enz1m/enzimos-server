import test from "node:test";
import assert from "node:assert/strict";
import { needsShare, onlyData, wanted } from "../src/lib/backups/bring.ts";

const it = (id, place) => ({ id, name: null, path: `/srv/pools/${place}`, place, bytes: 100, snapshot: "a" });

test("what is here is kept or put beside, and a missing pool's things go where they were sent", () => {
  const all = [it("share:docs", "tank/docs"), it("app:notes", "tank/apps/notes"), it("folder:old/films", "old/films"), it("vm:web", "gone/vms/web")];
  const here = [{ id: "folder:tank/docs", path: "/srv/pools/tank/docs", writable: true }, { id: "app:notes", path: "", writable: true }];
  all[2].agreed = "b";
  const films = { id: "folder:old/films", place: "tank/films", agreed: "b" };
  assert.deepEqual(wanted(all, here, { old: "tank", gone: "" }, false), [films]);
  assert.deepEqual(wanted(all, here, { old: "tank", gone: "" }, true), [{ id: "share:docs", beside: true }, films]);
});

test("an app counts as here only while it is installed", () => {
  const app = it("app:notes", "tank/app-notes");
  const kept = { id: app.id, path: app.path, writable: true, removed: true };
  assert.equal(onlyData(app, [kept]), true);
  assert.deepEqual(wanted([app], [kept], {}, false), []);
  assert.equal(onlyData(app, [{ ...kept, removed: false }]), false);
});

test("a reused share name does not hide the restored folder", () => {
  const item = { ...it("share:docs", "new/docs"), state: "back" };
  const old = { id: item.id, path: "/srv/pools/other/docs" };
  assert.deepEqual(wanted([item], [old], {}, false), [{ id: item.id }]);
  assert.equal(needsShare(item, [old, { id: "folder:new/docs" }]), true);
  assert.equal(needsShare(item, [old, { id: "share:other", path: item.path }]), false);
});

test("the restored Smart folder stops asking to share once it is published", () => {
  const item = { ...it("share:docs", "new/docs"), state: "back", result: { shared: false } };
  assert.equal(needsShare(item, [{ id: "smart:copy", path: "/run/closed/docs" }]), true);
  assert.equal(needsShare(item, [{ id: "share:docs", path: "/srv/pools/old/docs" }]), true);
  assert.equal(needsShare(item, [{ id: "smart:copy", path: item.path, writable: false }]), false);
});
