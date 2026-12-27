import test from "node:test";
import assert from "node:assert/strict";
import { setupCode } from "../src/lib/account/setup.ts";

test("setup accepts complete codes with leading zeroes and rejects incomplete or malformed input", () => {
  for (const input of ["001122334455", "0011-2233-4455", " 0011 2233 4455 ", "0011–2233–4455"])
    assert.equal(setupCode(input), "0011-2233-4455");
  for (const input of ["", "00112233445", "0011-2233-44556", "a001122334455", "0011/2233/4455"])
    assert.equal(setupCode(input), null);
});
