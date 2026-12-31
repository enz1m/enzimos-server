import test from "node:test";
import assert from "node:assert/strict";
import { markClosed, restoreChoices } from "../src/lib/settings/cloudRestore.ts";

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

test("places the person can't open are marked, come last and are not the default", () => {
  const labels = { original: "Original", choose: "Choose", shared: (name) => name };
  const private_ = {id: "share:Private", path: "/private", writable: true};
  const sources = markClosed([app, private_, share], ["Docs"]);
  const lost = restoreChoices("/private/note", sources, false, labels);
  assert.deepEqual(lost.options.map(o => o.label), ["Choose", "Original", "Docs", "Private"]);
  assert.deepEqual(lost.closed, ["original", "share:Private"]);
  assert.equal(lost.destination, "");
  assert.equal(restoreChoices("/media/note", sources, false, labels).destination, "original");
  assert.equal(restoreChoices("/gone/note", sources, false, labels).destination, "");
});
