import test from "node:test";
import assert from "node:assert/strict";
import { restoreChoices } from "../src/lib/settings/cloudRestore.ts";

const share = {id: "share:Docs", path: "/docs", writable: true};
const app = {id: "app:media", path: "/media", writable: true};

test("a missing file in a writable root defaults to a different path", () => {
  const choice = restoreChoices("/docs/note", [share]);
  assert.equal(choice.destination, share.id);
  assert.notEqual(share.path + "/" + choice.name, "/docs/note");
  assert.equal(choice.options.at(-1).value, "original");
  assert.equal(restoreChoices("/media/note", [app, share]).destination, share.id);
});

test("original-only recovery stays unselected until explicitly chosen", () => {
  const choice = restoreChoices("/media/note", [app, {...share, writable: false}]);
  assert.equal(choice.destination, "");
  assert.deepEqual(choice.options.map(o => o.value), ["", "original"]);
});

test("folder recovery only offers a new copy on writable classic and Smart shares", () => {
  const smart = {id: "smart:media", path: "/smart", writable: true};
  const other = [app, {...smart, writable: false}, {...share, writable: false}];
  const choice = restoreChoices("/docs/album", [...other, share, smart], true);
  assert.deepEqual(choice.options, [{value: share.id, label: "Docs"}, {value: smart.id, label: "Smart · /smart"}]);
  assert.equal(choice.destination, share.id);
  assert.equal(choice.name, "Recovered-album");
  assert.deepEqual(restoreChoices("/media/album", other, true).options, []);
  assert.equal(restoreChoices("/smart/photo", [...other, smart], true).destination, smart.id);
});
