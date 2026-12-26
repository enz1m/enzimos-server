import assert from "node:assert/strict";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { after, test } from "node:test";
import { fileURLToPath, pathToFileURL } from "node:url";
import { Window } from "happy-dom";
import { build } from "vite";
import { svelte } from "@sveltejs/vite-plugin-svelte";

const root = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "..");
const outDir = fs.mkdtempSync(path.join(os.tmpdir(), "enzimos-storage-busy-test-"));
after(() => fs.rmSync(outDir, { recursive: true, force: true }));

const win = new Window({ url: "https://localhost/?smart=ready" });
const realTimeout = globalThis.setTimeout;
const realClear = globalThis.clearTimeout;
const polls = new Set();
const slow = new Set();
let clock = 0;
let reply;
const json = (status, body) => Response.json(body, { status });

test("a page tells a busy, a starting and a silent server apart", async (t) => {
  const entry = path.join(outDir, "entry.js");
  const from = (file) => JSON.stringify(path.join(root, "src", file));
  fs.writeFileSync(
    entry,
    `export { mount, unmount, flushSync } from "svelte";
export { default as Overview } from ${from("pages/Overview.svelte")};
export { default as Pools } from ${from("pages/storage/Pools.svelte")};
export { ApiFailure } from ${from("lib/api/client.ts")};
export { fixtureStorage, smartDemo } from ${from("demo-smart.ts")};`,
  );
  await build({
    configFile: false,
    root,
    logLevel: "silent",
    plugins: [svelte()],
    build: { outDir: path.join(outDir, "dist"), minify: false, lib: { entry, formats: ["es"], fileName: () => "bundle.mjs" } },
  });

  const now = Date.now;
  Date.now = () => now() + clock;
  for (const name of Object.getOwnPropertyNames(win))
    if (/^(HTML|SVG|Element|Node|Text|Comment|Document|Event|CustomEvent|MouseEvent|KeyboardEvent|InputEvent|MutationObserver|CSS|StorageEvent)/.test(name) || !(name in globalThis))
      try {
        Object.defineProperty(globalThis, name, { value: win[name], configurable: true, writable: true });
      } catch {}
  for (const [name, value] of Object.entries({
    window: win,
    document: win.document,
    location: win.location,
    localStorage: win.localStorage,
    sessionStorage: win.sessionStorage,
    navigator: win.navigator,
    Event: win.Event,
    ResizeObserver: class { observe() {} unobserve() {} disconnect() {} },
    requestAnimationFrame: (f) => realTimeout(f, 0),
    cancelAnimationFrame: realClear,
    // The next question of a page is asked when the test says so.
    setTimeout: (f, ms, ...rest) => {
      if (!(ms >= 2000)) return realTimeout(f, ms, ...rest);
      polls.add(f);
      return f;
    },
    clearTimeout: (id) => polls.delete(id) || realClear(id),
    setInterval: (f, ms) => {
      if (ms === 20_000) slow.add(f);
      return f;
    },
    clearInterval: (id) => slow.delete(id),
    fetch: async (url) => (String(url).endsWith("/storage/smart-pools") ? reply() : json(404, { code: "not-found", message: "" })),
  }))
    Object.defineProperty(globalThis, name, { value, configurable: true, writable: true });

  const { mount, unmount, flushSync, Overview, Pools, ApiFailure, fixtureStorage, smartDemo } = await import(
    pathToFileURL(path.join(outDir, "dist/bundle.mjs")).href
  );
  const fresh = () => smartDemo("/api/v1/storage/smart-pools");
  const busy = () => json(409, { code: "storage-state-unavailable", message: "Smart storage is busy. Try again shortly." });
  const starting = () => json(503, { code: "starting", message: "" });
  const name = (await fresh().json()).pools[0].inventory.name;
  const storage = { ...fixtureStorage(), pools: [], shares: [] };
  let disks;
  const pages = [
    ["dashboard", Overview, { stats: null, cpuHistory: [], networkHistory: [], admin: true, loadDisks: async () => [], loadStorage: async () => disks() }],
    ["storage page", Pools, { storage, accounts: [], loadStorage: async () => disks(), onchanged() {} }],
  ];

  for (const [title, page, props] of pages)
    await t.test(title, async () => {
      let target, app;
      const settle = async () => {
        for (let n = 0; n < 5; n++) await new Promise((done) => realTimeout(done, 5));
        flushSync();
      };
      // Asks for two minutes and a second, as an open page does.
      const askOn = async (...answers) => {
        for (const answer of answers) {
          clock += 121_000 / answers.length;
          await ask(answer);
        }
      };
      const open = async (answer) => {
        polls.clear();
        reply = answer;
        target = win.document.body.appendChild(win.document.createElement("div"));
        app = mount(page, { target, props });
        await settle();
      };
      const ask = async (answer) => {
        reply = answer;
        const waiting = [...polls];
        polls.clear();
        waiting.forEach((f) => f());
        await settle();
      };
      const shows = (...texts) => texts.forEach((x) => assert.ok(target.textContent.includes(x), `"${x}" is missing`));
      const healthy = () => [...target.querySelectorAll(".success")].some((x) => x.textContent.trim() === "Healthy");
      const hides = (...texts) => texts.forEach((x) => assert.ok(!target.textContent.includes(x), `"${x}" is shown`));

      disks = () => storage;
      await open(fresh);
      shows(name);
      assert.ok(healthy());
      await ask(busy);
      shows(name, "Storage is busy");
      assert.ok(!healthy());
      hides("Opening your pools");
      await ask(starting);
      shows(name, "Opening your pools");
      assert.ok(!healthy());
      hides("Storage is busy");
      // The wait goes on through both answers, and a start may take longer.
      await askOn(busy, starting);
      shows("Opening your pools");
      await ask(busy);
      shows(name, "Storage hasn’t answered for a while", "The last known state is shown");
      assert.ok(!healthy());
      hides("Storage is busy");
      await ask(fresh);
      shows(name);
      assert.ok(healthy());
      hides("Storage hasn’t answered");
      await ask(() => {
        throw new TypeError("no network");
      });
      shows(name, "No connection to the server");
      assert.ok(!healthy());
      hides("couldn’t be checked");
      await ask(fresh);
      assert.ok(healthy());
      await ask(busy);
      clock += 3_600_000;
      await ask(busy);
      shows("Storage is busy");
      hides("Storage hasn’t answered");
      if (page === Pools) {
        await ask(fresh);
        let release;
        const otherTimers = slow.size;
        await ask(() => new Promise((resolve) => (release = resolve)));
        for (let i = 0; i <= 6; i++) {
          clock += 20_000;
          slow.forEach((f) => f());
          flushSync();
          assert.ok(!healthy());
        }
        shows("Storage hasn’t answered for a while");
        release(fresh());
        await settle();
        assert.ok(healthy());
        assert.equal(slow.size, otherTimers);
        disks = () => {
          throw new ApiFailure(409, "storage-state-unavailable", "");
        };
        const renamed = async () => {
          const data = await fresh().json();
          data.pools[0].inventory.name = "Renamed";
          return json(200, data);
        };
        await ask(renamed);
        shows("Renamed", "Storage is busy");
        await askOn(renamed, renamed, renamed);
        shows("Storage hasn’t answered for a while");
        disks = () => storage;
      } else {
        const badge = () =>
          [...target.querySelectorAll(".pool-item")].find((x) => x.textContent.includes("tank"))?.querySelector(".badge")?.textContent.trim();
        const tank = { ...fixtureStorage().pools[0], name: "tank", health: "online", locked: false };
        const later = async (answer, wait = 61_000) => {
          disks = answer;
          clock += wait;
          await ask(fresh);
        };
        await later(() => ({ ...storage, pools: [tank] }));
        assert.equal(badge(), "Healthy");
        await later(() => ({ ...storage, pools: [{ ...tank, health: "degraded" }] }));
        assert.equal(badge(), "Degraded");
        await later(() => ({ ...storage, pools: [tank] }));
        const silent = () => {
          throw new ApiFailure(409, "storage-state-unavailable", "");
        };
        await later(silent);
        assert.equal(badge(), "Storage is busy");
        await later(silent);
        await later(silent);
        assert.equal(badge(), "Needs attention");
        await later(() => ({ ...storage, pools: [tank] }));
        assert.equal(badge(), "Healthy");
        await ask(busy);
        await later(() => new Promise(() => {}));
        assert.equal(badge(), "Storage is busy");
        disks = () => storage;
      }
      unmount(app);

      await open(busy);
      shows("Storage is busy", "This page updates by itself");
      await askOn(starting, starting);
      shows("Opening your pools");
      await askOn(starting, starting);
      await askOn(starting, starting);
      shows("Storage hasn’t answered for a while", "A disk may have a problem");
      hides("The last known state");
      unmount(app);
    });
});
