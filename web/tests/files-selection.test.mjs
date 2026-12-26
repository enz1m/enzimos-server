import test from "node:test";
import assert from "node:assert/strict";
import { selection, tooLarge } from "../src/lib/files/filter.ts";

test("select all requires every matching page of the same view", async () => {
  const entries = Array.from({ length: 128 }, (_, i) => ({ name: `photo-${i}` }));
  const first = { entries, next: "more" };
  const last = { entries: [entries[0], { name: "Photo-last" }, { name: "other" }] };
  assert.equal(tooLarge({ paths: Array(4000).fill("photo-0001.jpg") }), false);
  assert.equal(tooLarge({ paths: Array(10000).fill("界".repeat(150)) }), true);
  let current = true;
  const collect = (fetch) => selection(first, "photo", fetch, () => current);
  assert.deepEqual(await collect(async () => last), [...entries.map(e => e.name), "Photo-last"]);
  await assert.rejects(collect(async () => { throw new Error("offline"); }), /offline/);
  assert.equal(await collect(async () => { current = false; return last; }), undefined);
});
