import test from "node:test";
import assert from "node:assert/strict";
import { smartUsage, watchSmartPools, backupResult, poolBreakdown } from "../src/lib/overview/telemetry.ts";
import { pollVisible } from "../src/lib/poll.ts";

globalThis.document ??= Object.assign(new EventTarget(), { hidden: false });

test("backup activity distinguishes the last success from subsequent jobs", () => {
  assert.deepEqual(backupResult({ last: 42 }), { ok: true, at: 42 });
  const job = { action: "backup", done: true, error: "failed" };
  assert.deepEqual(backupResult({ last: 42, job }), { ok: false, at: null });
  assert.deepEqual(backupResult({ job }), { ok: false, at: null });
  assert.deepEqual(backupResult({ last: 42, job: { ...job, action: "restore" } }), { ok: true, at: 42 });
  assert.equal(backupResult({ last: null, job: { ...job, done: false } }), null);
});

test("pool segments account for all used space including unnamed overhead", () => {
  const datasets = Array.from({ length: 5 }, (_, i) => ({ name: `pool/d${i}`, usedBytes: 18 }));
  const pool = { datasets, usedBytes: 90, sizeBytes: 100 };
  const parts = poolBreakdown(pool, "Other");
  assert.deepEqual(parts.at(-1), { label: "Other", bytes: 18, pct: 18 });
  assert.equal(parts.reduce((sum, p) => sum + p.pct, 0), 90);
  assert.deepEqual(poolBreakdown({ ...pool, datasets: [] }, "Other"), [{ label: "Other", bytes: 90, pct: 90 }]);
});

test("Smart Pool usage distinguishes missing readings from empty pools", () => {
  assert.equal(smartUsage([{}, { inventory: { usedBytes: null } }]), null);
  assert.equal(smartUsage([{ inventory: { usedBytes: 0 } }]), 0);
  assert.equal(smartUsage([{ inventory: { usedBytes: 7 } }, {}, { inventory: { usedBytes: 9 } }]), 16);
});

test("busy Smart Pool snapshots are retried until inventory returns", async (t) => {
  t.mock.timers.enable({ apis: ["setTimeout"] });
  const busy = { activity: { id: "job" }, pools: [] };
  const full = { pools: ["home"] };
  const results = [busy, busy, full];
  const seen = [];
  const stop = watchSmartPools(async () => results.shift(), data => seen.push(data));
  for (let i = 0; i < 4; i++) {
    await Promise.resolve();
    await Promise.resolve();
    t.mock.timers.tick(2000);
  }
  stop();
  assert.deepEqual(seen, [busy, busy, full]);
});

test("a hidden page asks for nothing and catches up once when shown", (t) => {
  t.mock.timers.enable({ apis: ["setInterval", "Date"] });
  let runs = 0;
  const stop = pollVisible(() => runs++, 1000);
  t.mock.timers.tick(1000);
  assert.equal(runs, 1);
  document.hidden = true;
  t.mock.timers.tick(5000);
  assert.equal(runs, 1);
  document.hidden = false;
  document.dispatchEvent(new Event("visibilitychange"));
  document.dispatchEvent(new Event("visibilitychange"));
  assert.equal(runs, 2);
  stop();
  t.mock.timers.tick(5000);
  assert.equal(runs, 2);
});
