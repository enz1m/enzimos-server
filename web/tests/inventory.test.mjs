import test from "node:test";
import assert from "node:assert/strict";
import { api } from "../src/lib/api/client.ts";

test("a failed storage read releases the next inventory read without blocking other pages", async (t) => {
  const calls = [];
  const first = Promise.withResolvers();
  t.mock.method(globalThis, "fetch", async (url) => {
    calls.push(url);
    if (url === "/api/v1/storage") return first.promise;
    return Response.json({ ok: true });
  });

  const storage = api.storage();
  const smart = api.smartPools();
  await api.health();
  assert.ok(calls.includes("/api/v1/storage"));
  assert.ok(!calls.includes("/api/v1/storage/smart-pools"));

  first.resolve(Response.json({ code: "busy", message: "Busy" }, { status: 409 }));
  await assert.rejects(storage, { status: 409, code: "busy" });
  assert.deepEqual(await smart, { ok: true });
  assert.equal(calls.at(-1), "/api/v1/storage/smart-pools");
});
