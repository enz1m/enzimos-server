import test from "node:test";
import assert from "node:assert/strict";
import { timeLeft, wanted } from "../src/lib/backups/bring.ts";

const it = (id, place) => ({ id, name: null, path: `/srv/pools/${place}`, place, bytes: 100, snapshot: "a" });

test("what is here is kept or put beside, and a missing pool's things go where they were sent", () => {
  const all = [it("share:docs", "tank/docs"), it("app:notes", "tank/apps/notes"), it("folder:old/films", "old/films"), it("vm:web", "gone/vms/web")];
  const here = [{ id: "folder:tank/docs", path: "/srv/pools/tank/docs", writable: true }, { id: "app:notes", path: "", writable: true }];
  all[2].agreed = "b";
  const films = { id: "folder:old/films", place: "tank/films", agreed: "b" };
  assert.deepEqual(wanted(all, here, { old: "tank", gone: "" }, false), [films]);
  assert.deepEqual(wanted(all, here, { old: "tank", gone: "" }, true), [{ id: "share:docs", beside: true }, films]);
});

test("the time left follows what is back, and stays unknown at the start", () => {
  const items = [{ ...it("a", "t/a"), state: "back" }, { ...it("b", "t/b"), state: "waits" }, { ...it("c", "t/c"), state: "failed" }];
  const job = { bytes: 10, total: 20 };
  assert.equal(timeLeft({ since: 0, ended: null, items }, "b", job, 300), 100);
  assert.equal(timeLeft({ since: 0, ended: null, items }, "b", job, 30), null);
});
