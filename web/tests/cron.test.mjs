import { describe, it } from "node:test";
import assert from "node:assert/strict";
import { validateCron } from "../src/lib/automation/cron.ts";

// Keep in sync with crates/enzimos-server-system/src/automation/cron.rs::tests::shared_validation_vectors.
const VALID = [
  "* * * * *",
  "0 2 * * *",
  "*/15 0-23/2 1,15 1-12 0-7",
  "0 */24 * * *",
  "*/60 * * * *",
  "0 0 */31 */12 */8",
  "5-15/5 0 * * 7",
  "0 3 1-31/10 * 1,3,5",
];

const INVALID = [
  "not a cron",
  "* * * *",
  "* * * * * *",
  "* * * * * bash",
  "*/0 * * * *",
  "*/61 * * * *",
  "0 */25 * * *",
  "0 0 */32 * *",
  "0 0 * */13 *",
  "0 0 * * */9",
  "5/10 * * * *",
  "0 2/4 * * *",
  "1,,3 * * * *",
  "0 24 * * *",
  "0 0 0 * *",
  "0 0 * * 8",
  "5-2 * * * *",
  "1-5/2/3 * * * *",
  "1-2-3 * * * *",
  "* * * * *\n",
];

describe("validateCron parity with backend cron.rs", () => {
  it("allows blank schedule (manual-only)", () => {
    assert.equal(validateCron(""), "");
    assert.equal(validateCron("   "), "");
  });

  it("accepts every valid schedule accepted by cron.rs", () => {
    for (const expr of VALID) {
      assert.equal(validateCron(expr), "", `expected valid: ${expr}`);
    }
  });

  it("rejects every invalid schedule rejected by cron.rs", () => {
    for (const expr of INVALID) {
      assert.notEqual(validateCron(expr), "", `expected invalid: ${JSON.stringify(expr)}`);
    }
  });
});
