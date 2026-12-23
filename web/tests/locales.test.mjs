import test from "node:test";
import assert from "node:assert/strict";
import { formattingLocale } from "../src/lib/i18n/locales.ts";

test("dates follow the chosen language, in the browser's own way when it has one", () => {
  assert.equal(formattingLocale("en", ["en-US@posix", "hu-HU", "en-GB"]), "en-GB");
  assert.equal(formattingLocale("ja", ["hu-HU", "en-GB"]), "ja");
  assert.equal(formattingLocale("zh-Hans", ["zh-TW", "zh-CN"]), "zh-CN");
});
