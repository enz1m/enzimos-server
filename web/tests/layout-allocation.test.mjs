import { describe, it } from "node:test";
import assert from "node:assert/strict";
import { formatInitialAllocation, isDiskLowSpace } from "../src/lib/storage/layout.ts";

describe("formatInitialAllocation", () => {

});

it("flags disks by their free share and by what a change needs", () => {
  assert.equal(isDiskLowSpace(215e9, 210e9), false);
  assert.equal(isDiskLowSpace(215e9, 10e9), true);
  assert.equal(isDiskLowSpace(4e12, 1e12), false);
  assert.equal(isDiskLowSpace(4e12, 1e12, 2e12), true);
});
