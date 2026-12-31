import test from "node:test";
import assert from "node:assert/strict";
import { readFileSync, readdirSync } from "node:fs";
import { FluentBundle, FluentResource } from "@fluent/bundle";

const root = new URL("../src/lib/i18n/", import.meta.url);
const read = (file) => readFileSync(new URL(file, root), "utf8");
const source = read("en.ftl");
const lines = (text) => new Map(Array.from(text.matchAll(/^([\w-]+) = (.*)$/gm), (m) => [m[1], m[2]]));
const brands =
  /Time Machine|WireGuard|Tailscale|NetBird|Docker|Coral|enzimOS|Btrfs|btrfs|Cloudflare|Let’s Encrypt|SMB Multichannel/g;
for (const file of readdirSync(root).filter((name) => name.endsWith(".ftl"))) {
  test(file + " covers the English catalog and preserves product names", () => {
    const text = read(file);
    const bundle = new FluentBundle(file.slice(0, -4));
    assert.deepEqual(bundle.addResource(new FluentResource(text)), []);
    const local = lines(text);
    for (const [key, value] of lines(source)) {
      assert.ok(bundle.hasMessage(key), key);
      for (const name of value.match(brands) ?? []) assert.ok(local.get(key)?.includes(name), key + " " + name);
      if (key.startsWith("ui-") || key.startsWith("ops-")) {
        assert.deepEqual(local.get(key)?.match(/\$\w+/g)?.sort() ?? [], value.match(/\$\w+/g)?.sort() ?? [], key);
      }
    }
  });
}

test("the page that tries the start again says the same as the catalogs", () => {
  const start = readFileSync(new URL("../public/start.js", import.meta.url), "utf8");
  for (const file of readdirSync(root).filter((name) => name.endsWith(".ftl"))) {
    const text = lines(read(file));
    const said = ["error-unreachable", "startup-retry-hint", "startup-retry"].map((key) => JSON.stringify(text.get(key)));
    assert.ok(start.includes(`${file.slice(0, 2)}: [${said.join(", ")}]`), file);
  }
});
