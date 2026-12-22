import test from "node:test";
import assert from "node:assert/strict";
import { restoreChoices } from "../src/lib/settings/cloudRestore.ts";

const share = {id: "share:Docs", path: "/docs", writable: true};
const app = {id: "app:media", path: "/media", writable: true};

test("a file goes back to its original location while that still exists", () => {
  const choice = restoreChoices("/media/note", [app, share], false, (name) => name + " (shared)");
  assert.equal(choice.destination, "original");
  assert.deepEqual(choice.options.map(o => o.label), ["Original location", "Docs (shared)"]);
});

test("without a known original location nothing is preselected", () => {
  const smart = {id: "smart:media", path: "/smart", writable: true};
  for (const choice of [restoreChoices("/gone/note", [app, share, smart]), restoreChoices("/docs/album", [app, share, smart], true)]) {
    assert.equal(choice.destination, "");
    assert.deepEqual(choice.options.map(o => o.value), ["", share.id, smart.id]);
  }
  const locked = [app, {...smart, writable: false}, {...share, writable: false}];
  assert.deepEqual(restoreChoices("/media/album", locked, true).options, []);
});
