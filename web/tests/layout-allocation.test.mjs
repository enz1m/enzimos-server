import { describe, it } from "node:test";
import assert from "node:assert/strict";
import { formatInitialAllocation, isDiskLowSpace } from "../src/lib/storage/layout.ts";

describe("formatInitialAllocation", () => {
  it("reports the participating disk count for FastMirror", () => {
    assert.equal(
      formatInitialAllocation({ kind: "fastMirror", ssd_side: ["a"], hdd_side: ["b"] }, 91, 2),
      "91 GiB on 2 disks",
    );
  });

  it("reports single disk for single recipe and multi-disk for copies, stripe, and parity", () => {
    assert.equal(formatInitialAllocation({ kind: "single" }, 50, 1), "50 GiB on 1 disk");
    assert.equal(formatInitialAllocation({ kind: "copies", n: 2 }, 100, 2), "100 GiB on 2 disks");
    assert.equal(formatInitialAllocation({ kind: "stripe" }, 200, 3), "200 GiB across 3 disks");
    assert.equal(
      formatInitialAllocation({ kind: "parity", p: 1 }, 100, 4),
      "100 GiB per disk · 300 GiB before filesystem and integrity overhead",
    );
  });

  it("rounds fractional GiB values cleanly", () => {
    assert.equal(
      formatInitialAllocation({ kind: "fastMirror" }, 43.921875, 4),
      "43.9 GiB on 4 disks",
    );
    assert.equal(
      formatInitialAllocation({ kind: "fastMirror" }, 44.0, 4),
      "44 GiB on 4 disks",
    );
  });
});

it("flags disks by their free share and by what a change needs", () => {
  assert.equal(isDiskLowSpace(215e9, 210e9), false);
  assert.equal(isDiskLowSpace(215e9, 10e9), true);
  assert.equal(isDiskLowSpace(4e12, 1e12), false);
  assert.equal(isDiskLowSpace(4e12, 1e12, 2e12), true);
});
