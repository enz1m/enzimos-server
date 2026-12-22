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
