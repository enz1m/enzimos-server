import { describe, it } from "node:test";
import assert from "node:assert/strict";
import {
  canRunBenchmark,
  canSaveAiSettings,
  effectiveDefaultModel,
  serviceStatusKey,
} from "../src/lib/local-ai.ts";

describe("local-ai status helpers", () => {
  it("reports stopped when enabled but inference daemon is unreachable", () => {
    assert.equal(serviceStatusKey({ enabled: true, available: false }), "local-ai-status-stopped");
    assert.equal(serviceStatusKey({ enabled: true, available: true }), "local-ai-status-running");
    assert.equal(serviceStatusKey({ enabled: false, available: false }), "local-ai-status-off");
    assert.equal(serviceStatusKey({ enabled: false, available: true }), "local-ai-status-off");
  });

  it("returns null default model when no models are installed", () => {
    const models = [{ id: "qwen3.5-2b", installed: false }];
    assert.equal(effectiveDefaultModel({ defaultModel: "qwen3.5-2b", models }), null);
    assert.equal(effectiveDefaultModel({ defaultModel: null, models: [] }), null);
  });

  it("returns installed default model or falls back to first installed model", () => {
    const models = [
      { id: "qwen3.5-2b", installed: false },
      { id: "llama3-8b", installed: true },
    ];
    assert.equal(effectiveDefaultModel({ defaultModel: "qwen3.5-2b", models }), "llama3-8b");
    assert.equal(effectiveDefaultModel({ defaultModel: "llama3-8b", models }), "llama3-8b");
  });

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
