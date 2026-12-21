import test from "node:test";
import assert from "node:assert/strict";
import { matchingEntries } from "../src/lib/files/filter.ts";

test("filter matches partial names without changing the original selection targets", () => {
  const entries = [{ name: "Family" }, { name: "Résumé.pdf" }, { name: "photos.zip" }];
  assert.deepEqual(matchingEntries(entries, " AMI "), [entries[0]]);
  assert.deepEqual(matchingEntries(entries, "re\u0301sum"), [entries[1]]);
  assert.deepEqual(matchingEntries(entries, "missing"), []);
  assert.equal(matchingEntries(entries, " "), entries);
});
