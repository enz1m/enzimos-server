import test from "node:test";
import assert from "node:assert/strict";
import { everything, tooLarge } from "../src/lib/files/filter.ts";
import { among, fits, tops } from "../src/lib/files/items.ts";

test("select all requires every page of the same view", async () => {
  const entries = Array.from({ length: 128 }, (_, i) => ({ name: `photo-${i}` }));
  const first = { entries, next: "more" };
  const last = { entries: [entries[0], { name: "last" }] };
  assert.equal(tooLarge({ paths: Array(4000).fill("photo-0001.jpg") }), false);
  assert.equal(tooLarge({ paths: Array(10000).fill("界".repeat(150)) }), true);
  let current = true;
  const collect = (fetch) => everything(first, fetch, () => current);
  assert.deepEqual(await collect(async () => last), [...entries, { name: "last" }]);
  await assert.rejects(collect(async () => { throw new Error("offline"); }), /offline/);
  assert.equal(await collect(async () => { current = false; return last; }), undefined);
});

test("a folder is not moved where it is, nor pasted into itself", () => {
  const items = [{ name: "trip", kind: "folder", share: "family", path: "photos/trip" }];
  assert.equal(fits(items, "family", "photos", true), false);
  assert.equal(fits(items, "family", "photos", false), true);
  assert.equal(fits(items, "family", "photos/trip", true), false);
  assert.equal(fits(items, "family", "photos/trip", false), false);
  assert.equal(fits(items, "family", "photos/trip/day 1", true), false);
  assert.equal(fits(items, "family", "photos/trip 2", true), true);
  assert.equal(fits(items, "family", "", true), true);
  assert.equal(fits(items, "work", "photos", true), true);
});

test("what is inside a chosen folder goes along with it", () => {
  const item = (share, path, kind = "file") => ({ share, path, kind, name: path.split("/").pop() });
  const items = [item("family", "trips/2026/plan.txt"), item("family", "trips", "folder"), item("family", "trips 2/plan.txt"), item("work", "trips/plan.txt")];
  assert.deepEqual(tops(items), items.slice(1));
});

test("a copy is called a duplicate only in the folder it comes from", () => {
  const items = [{ name: "plan.txt", kind: "file", share: "family", path: "trips/plan.txt" }];
  assert.equal(among(items, "family", "trips"), true);
  assert.equal(among(items, "family", "trips/2026"), false);
  assert.equal(among(items, "family", ""), false);
  assert.equal(among(items, "work", "trips"), false);
});
