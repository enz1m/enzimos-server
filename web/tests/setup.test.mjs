import test from "node:test";
import assert from "node:assert/strict";
import { setupCode } from "../src/lib/account/setup.ts";

test("setup keeps leading zeroes with a keypad or pasted display code", () => {
  for (const input of ["001122334455", "0011-2233-4455", " 0011 2233 4455 ", "0011–2233–4455"])
    assert.equal(setupCode(input), "0011-2233-4455");
});

test("incomplete or mistyped codes do not consume a sign-in attempt", () => {
  for (const input of ["", "00112233445", "0011-2233-44556", "a001122334455", "0011/2233/4455"])
    assert.equal(setupCode(input), null);
});
