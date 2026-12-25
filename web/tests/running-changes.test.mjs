import assert from "node:assert/strict";
import { test } from "node:test";
import { runPlanned } from "../src/lib/api/client.ts";

test("a change goes on when a reply is lost or the server starts again", async () => {
  const op = { id: "1".repeat(32), operation: "pool-check-set", planSha256: "a", state: "planned", progress: "" };
  const replies = [
    () => { throw new TypeError("dropped"); },
    () => Response.json({ ...op, state: "running", progress: "starting" }),
    () => Response.json({ code: "starting", message: "" }, { status: 503 }),
    () => { throw new TypeError("dropped"); },
    () => Response.json({ ...op, state: "completed" }),
  ];
  const asked = [], heard = [];
  globalThis.fetch = async (url, { method }) => {
    asked.push(method);
    return replies.shift()();
  };
  const wait = globalThis.setTimeout;
  globalThis.setTimeout = (f, ms) => wait(f, ms >= 5000 ? ms : 0);
  try {
    assert.equal((await runPlanned(op, { onlost: (lost) => heard.push(lost) })).state, "completed");
  } finally {
    globalThis.setTimeout = wait;
  }
  assert.deepEqual(asked, ["POST", "GET", "GET", "GET", "GET"]);
  assert.deepEqual(heard, [true, false, true, false]);
});
