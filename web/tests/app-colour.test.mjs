import test from "node:test";
import assert from "node:assert/strict";
import { frameColour } from "../src/lib/apps/colour.ts";

const pixels = (...parts) => new Uint8ClampedArray(parts.flatMap(([count, ...rgba]) => Array(count).fill(rgba).flat()));

test("a frame takes the logo's main colour, never its white, black or background", () => {
  const orange = [40, 240, 120, 20, 255];
  const teal = [10, 20, 160, 150, 255];
  assert.match(frameColour(pixels([500, 255, 255, 255, 255], [300, 0, 0, 0, 255], orange, teal)), /^hsl\(27 68% 46%\)$/);
  const neutral = frameColour(pixels([100, 20, 20, 20, 255], [100, 255, 0, 0, 0]));
  assert.match(neutral, /^hsl\(217 /);
});
