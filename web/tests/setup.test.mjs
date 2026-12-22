import test from "node:test";
import assert from "node:assert/strict";
import { dashboardUrls, setupCode, watchConsoleSetup } from "../src/lib/account/setup.ts";

test("setup keeps leading zeroes with a keypad or pasted display code", () => {
  for (const input of ["001122334455", "0011-2233-4455", " 0011 2233 4455 ", "0011–2233–4455"])
    assert.equal(setupCode(input), "0011-2233-4455");
});

test("incomplete or mistyped codes do not consume a sign-in attempt", () => {
  for (const input of ["", "00112233445", "0011-2233-44556", "a001122334455", "0011/2233/4455"])
    assert.equal(setupCode(input), null);
});

test("console waits through an outage and stops after remote setup", async (t) => {
  t.mock.timers.enable({ apis: ["setTimeout"] });
  let calls = 0, finished = 0;
  const stop = watchConsoleSetup(async () => {
    if (++calls === 1) throw new Error("offline");
    return { setupRequired: calls < 3 };
  }, () => finished++);
  for (const expected of [0, 0, 1, 1]) {
    t.mock.timers.tick(5000);
    await Promise.resolve();
    assert.equal(finished, expected);
  }
  stop();
  assert.equal(calls, 3);
});

test("leaving setup cancels queued checks and ignores responses in flight", async (t) => {
  t.mock.timers.enable({ apis: ["setTimeout"] });
  let calls = 0;
  const health = async () => {
    calls++;
    return { setupRequired: false };
  };
  const finish = () => assert.fail("stale setup response");
  watchConsoleSetup(health, finish)();
  t.mock.timers.tick(5000);
  assert.equal(calls, 0);
  const stop = watchConsoleSetup(health, finish);
  t.mock.timers.tick(5000);
  stop();
  await Promise.resolve();
  t.mock.timers.tick(5000);
  assert.equal(calls, 1);
});

test("the console offers the local name and IPv4 addresses, or IPv6 without any", () => {
  assert.deepEqual(dashboardUrls("tower", ["fd00::20", "192.168.2.20"]), ["https://tower.local", "https://192.168.2.20"]);
  assert.deepEqual(dashboardUrls("tower", ["fd00::20"]), ["https://tower.local", "https://[fd00::20]"]);
  assert.deepEqual(dashboardUrls("", ["10.0.0.2"]), ["https://10.0.0.2"]);
  assert.deepEqual(dashboardUrls("tower", []), []);
});
