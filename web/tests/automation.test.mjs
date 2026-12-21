import test from "node:test";
import assert from "node:assert/strict";
import { validateCron } from "../src/lib/automation/cron.ts";

test("validateCron accepts empty and valid 5-field expressions", () => {
  assert.equal(validateCron(""), "");
  assert.equal(validateCron("   "), "");
  assert.equal(validateCron("* * * * *"), "");
  assert.equal(validateCron("0 2 * * *"), "");
  assert.equal(validateCron("*/15 0-23/2 1,15 1-12 0-7"), "");
});

test("validateCron returns an inline error for invalid expressions", () => {
  assert.notEqual(validateCron("not a cron"), "");
  assert.notEqual(validateCron("* * * *"), "");
  assert.notEqual(validateCron("60 * * * *"), "");
  assert.notEqual(validateCron("* 24 * * *"), "");
  assert.notEqual(validateCron("* * 0 * *"), "");
  assert.notEqual(validateCron("* * * 13 *"), "");
  assert.notEqual(validateCron("* * * * 8"), "");
  assert.notEqual(validateCron("5-2 * * * *"), "");
  assert.notEqual(validateCron("*/0 * * * *"), "");
});
