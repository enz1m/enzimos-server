import test from "node:test";
import assert from "node:assert/strict";
import { restoreChoices } from "../src/lib/settings/cloudRestore.ts";

const share = {id: "share:Docs", path: "/docs", writable: true};
const smart = {id: "smart:1", path: "/pools/home/photos", writable: true};
const app = {id: "app:media", path: "/media", writable: true};

test("a file goes back to its original location while that still exists", () => {
  const choice = restoreChoices("/media/note", [app, share, smart], false, {
    original: "Original location", choose: "Choose", shared: (name) => name + " (shared)",
  });
  assert.equal(choice.destination, "original");
  assert.deepEqual(choice.options.map(o => o.label), [
    "Original location", "Docs (shared)", "Smart · /pools/home/photos (shared)",
  ]);
});
