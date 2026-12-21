import test from "node:test";
import assert from "node:assert/strict";
import { readFileSync, readdirSync } from "node:fs";
import { FluentBundle, FluentResource } from "@fluent/bundle";

const root = new URL("../src/lib/i18n/", import.meta.url);
const read = (file) => readFileSync(new URL(file, root), "utf8");
const source = read("en.ftl");
const lines = (text) => new Map(Array.from(text.matchAll(/^([\w-]+) = (.*)$/gm), (m) => [m[1], m[2]]));
const brands =
  /Time Machine|WireGuard|Tailscale|NetBird|Docker|Coral|enzimOS|Btrfs|btrfs|Cloudflare|Let’s Encrypt|FastMirror|SMB Multichannel/g;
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

const forbidden = {
  "zh-Hans.ftl": [/泳池|游泳池|股份|股票|港口|集装箱港|磨砂|擦洗|镜子|纽带|武器时间表|武器表|活動登陸點|没有活动登陆点/],
  "ru.ftl": [/[Бб]ассейн|[Аа]кци[яийю]|Диски для бильярда|Расписание рук|График работы рук|Приемная ИПК/],
  "ja.ftl": [/株式|コンテナ港|腕のスケジュール|腕スケジュール|写真を撮って/],
  "id.ftl": [/[Kk]olam renang|[Kk]olam\b|Pelabuhan|pelabuhan|Menjalin kedekatan|Jadwal tangan|Jadwal lengan|Menggosok|kait web/],
  "hi.ftl": [/आभाषी दुनिया|पत्तन|गहरा संबंध|अ- हथियार|मलना/],
  "bn.ftl": [/বন্দর|হাতের সময়সূচি|বার স্কেল/],
};

const navSnapshotsMustNotBeSnapshot = {
  "zh-Hans.ftl": /快照/,
  "ru.ftl": /[Сс]ним/,
  "ja.ftl": /スナップショット/,
  "id.ftl": /[Jj]epretan|[Ss]napshot/,
  "hi.ftl": /स्नैपशॉट/,
  "bn.ftl": /স্ন্যাপশট/,
};

for (const [file, patterns] of Object.entries(forbidden)) {
  test(file + " forbids context-free mistranslations of storage and network terms", () => {
    const text = read(file);
    const local = lines(text);
    for (const [key, value] of local) {
      for (const rx of patterns) {
        assert.doesNotMatch(value, rx, `${file} ${key}: ${value}`);
      }
    }
    assert.doesNotMatch(local.get("nav-snapshots") ?? "", navSnapshotsMustNotBeSnapshot[file], `${file} nav-snapshots`);
  });
}
