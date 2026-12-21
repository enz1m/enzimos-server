import test from "node:test";
import assert from "node:assert/strict";
import { classifyPlanChanges } from "../src/lib/storage/planChanges.ts";

test("classifyPlanChanges separates package updates from plain string change lists", () => {
  const vmPlan = {
    vm: { name: "alpine", action: "create" },
    changes: ["2 virtual CPUs, 1 GiB memory", "disk0: a new 4 GiB disk"],
  };
  assert.deepEqual(classifyPlanChanges(vmPlan), {
    packageChanges: null,
    textChanges: ["2 virtual CPUs, 1 GiB memory", "disk0: a new 4 GiB disk"],
  });

  const updatePlan = {
    released: "2026-12-21T00:00:00Z",
    changes: [
      { name: "linux", from: "7.3.8", to: "7.3.9" },
      { name: "enzimos-server", to: "0.2.0" },
    ],
  };
  assert.deepEqual(classifyPlanChanges(updatePlan), {
    packageChanges: updatePlan.changes,
    textChanges: [],
  });

  assert.deepEqual(classifyPlanChanges({ released: "2026-12-21T00:00:00Z", changes: [] }), {
    packageChanges: [],
    textChanges: [],
  });

  assert.deepEqual(classifyPlanChanges({ changes: [] }), {
    packageChanges: null,
    textChanges: [],
  });

  assert.deepEqual(classifyPlanChanges({}), {
    packageChanges: null,
    textChanges: [],
  });
});
