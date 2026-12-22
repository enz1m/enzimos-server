import { describe, it } from "node:test";
import assert from "node:assert/strict";
import { canRunBenchmark, canSaveAiSettings } from "../src/lib/local-ai.ts";

describe("local-ai status helpers", () => {

  it("gates benchmark and settings save on live availability and installed models", () => {
    assert.equal(canRunBenchmark(null), false);
    assert.equal(canRunBenchmark({ enabled: true, available: false, models: [{ id: "m", installed: true }] }), false);
    assert.equal(canRunBenchmark({ enabled: true, available: true, models: [{ id: "m", installed: false }] }), false);
    assert.equal(canRunBenchmark({ enabled: true, available: true, models: [{ id: "m", installed: true }] }), true);
    assert.equal(canSaveAiSettings(null), false);
    assert.equal(canSaveAiSettings({ available: false }), false);
    assert.equal(canSaveAiSettings({ available: true }), true);
  });
});
