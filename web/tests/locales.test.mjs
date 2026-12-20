import test from "node:test";
import assert from "node:assert/strict";
import { localeChain } from "../src/lib/i18n/locales.ts";

test("load each preferred locale once in fallback order", () => {
  assert.deepEqual(localeChain(["zh-Hans", "ZH", "ja-JP", "ja"]), ["zh-hans", "zh", "ja-jp", "ja", "en-us", "en"]);
  assert.deepEqual(localeChain(["en-GB", "id"]), ["en-gb", "en", "id", "en-us"]);
  assert.deepEqual(localeChain([]), ["en-us", "en"]);
});
