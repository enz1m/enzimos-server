import test from "node:test";
import assert from "node:assert/strict";
import { shareTitle } from "../src/lib/files/names.ts";

test("only shares with the same name show their pool", () => {
  const all = [
    { name: "photos", pool: "tank" },
    { name: "sp-1", displayName: "Photos", pool: "home" },
    { name: "docs", pool: "tank" },
  ];
  assert.deepEqual(all.map((s) => shareTitle(s, all)), ["photos (tank)", "Photos (home)", "docs"]);
});
