import { it } from "node:test";
import assert from "node:assert/strict";
import { isDiskLowSpace, warningKey } from "../src/lib/storage/layout.ts";

it("flags disks by their free share and by what a change needs", () => {
  assert.equal(isDiskLowSpace(215e9, 210e9), false);
  assert.equal(isDiskLowSpace(215e9, 10e9), true);
  assert.equal(isDiskLowSpace(4e12, 1e12), false);
  assert.equal(isDiskLowSpace(4e12, 1e12, 2e12), true);
});

it("keeps a warning without a text of its own as it is", () => {
  assert.equal(warningKey("Unprotected layout: losing any participating disk can lose every file in this folder."), "folder-warn-lost");
  assert.equal(warningKey("Pinned to 3 disk(s) — adding more disks to the pool later will not expand this folder."), "folder-warn-pinned");
  assert.equal(warningKey("Something new"), null);
});
