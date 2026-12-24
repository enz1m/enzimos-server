import test from "node:test";
import assert from "node:assert/strict";
import { freeName, runningAtOnce, sizes, upTo, validName } from "../src/lib/sandboxes/choices.ts";

test("only what the server allows can be chosen", () => {
  assert.deepEqual(sizes({ maxCpus: 4, maxMemoryMib: 5000 }).map((s) => s.name), ["small", "medium"]);
  assert.deepEqual(sizes({ maxCpus: 1, maxMemoryMib: 1024 }), [{ name: "small", cpus: 1, memoryMib: 1024 }]);
  assert.deepEqual(upTo([1, 3, 7, 14], 7, 10), [1, 3, 7, 10]);
  const limits = runningAtOnce({ maxRunning: 4, maxExisting: 12, maxRunningPerAgent: 3, maxExistingPerAgent: 6 }, 2);
  assert.deepEqual([limits.maxRunning, limits.maxRunningPerAgent, limits.maxExisting], [2, 2, 12]);
});

test("names fit the service's rules", () => {
  assert.equal(freeName(["sandbox", "sandbox-2"]), "sandbox-3");
  for (const name of ["photo-site", "a"]) assert.ok(validName(name), name);
  for (const name of ["", "-a", "a-", "A", "a b", "a".repeat(41)]) assert.ok(!validName(name), name);
});
