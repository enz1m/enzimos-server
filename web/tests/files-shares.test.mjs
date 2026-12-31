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
const outDir = fs.mkdtempSync(path.join(os.tmpdir(), "enzimos-files-shares-test-"));
after(() => fs.rmSync(outDir, { recursive: true, force: true }));

test("the side bar follows the shares the server lists", async () => {
  const entry = path.join(outDir, "entry.js");
  const from = (file) => JSON.stringify(path.join(root, "src", file));
  fs.writeFileSync(
    entry,
    `export { mount, unmount, flushSync } from "svelte";
export { default as Files } from ${from("pages/Files.svelte")};
export { ApiFailure } from ${from("lib/api/client.ts")};
export { toasts } from ${from("lib/ui/toast.svelte.ts")};`,
  );
  await build({
    configFile: false,
    root,
    logLevel: "silent",
    plugins: [svelte()],
    build: { outDir: path.join(outDir, "dist"), minify: false, lib: { entry, formats: ["es"], fileName: () => "bundle.mjs" } },
  });
  const win = new Window({ url: "https://localhost/" });
  let poll;
  for (const name of Object.getOwnPropertyNames(win))
    if (/^(HTML|SVG|Element|Node|Text|Comment|Document|Event|CustomEvent|MouseEvent|KeyboardEvent|InputEvent|MutationObserver|CSS)/.test(name) || !(name in globalThis))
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
    setInterval: (f, ms) => (ms === 3000 ? (poll = f) : 0),
    clearInterval: () => {},
    fetch: async () => Response.json({ code: "not-found", message: "" }, { status: 404 }),
  }))
    Object.defineProperty(globalThis, name, { value, configurable: true, writable: true });
  const { mount, unmount, flushSync, Files, ApiFailure, toasts } = await import(pathToFileURL(path.join(outDir, "dist/bundle.mjs")).href);

  const share = (name, unavailable = false) => ({ name, level: "write", readOnly: false, snapshots: false, unavailable });
  let listed = [share("films"), share("photos", true)];
  const api = {
    shares: async () => listed,
    list: async (name, folder) => ({ share: name, path: folder, writable: true, entries: [{ name: `a file in ${name}`, kind: "file", size: 1, modified: 1 }], next: null }),
  };
  const target = win.document.body.appendChild(win.document.createElement("div"));
  const app = mount(Files, { target, props: { api } });
  const settle = async () => {
    for (let n = 0; n < 5; n++) await new Promise((done) => setTimeout(done, 5));
    flushSync();
  };
  const names = () => [...target.querySelectorAll(".place strong")].map((x) => x.textContent);
  await settle();
  assert.deepEqual(names(), ["films", "photos"]);
  assert.ok(target.textContent.includes("a file in films"));

  listed = [{ ...share("photos"), incomplete: true }];
  await poll();
  await settle();
  assert.deepEqual(names(), ["photos", "films"]);
  assert.ok(target.textContent.includes("a file in films"));

  listed = [share("music"), share("work")];
  await poll();
  await settle();
  assert.deepEqual(names(), ["music", "work"]);
  assert.match(target.querySelector(".crumbs").textContent, /films/);
  assert.match(target.textContent, /can't be opened any more/);
  assert.doesNotMatch(target.textContent, /a file in|Upload/);
  const drop = new Event("drop", { bubbles: true, cancelable: true });
  drop.dataTransfer = { files: [{}] };
  target.querySelector(".middle").dispatchEvent(drop);
  assert.match(toasts[0].body, /can't be opened any more/);
  listed = [share("films"), ...listed];
  await poll();
  await settle();
  assert.ok(target.textContent.includes("a file in films"));
  listed = [share("music"), share("work")];
  await poll();
  await settle();
  const calls = [];
  let finish;
  api.search = async (name, within, found) => {
    calls.push(within);
    const entry = { name, path: name, kind: "file", size: 1, modified: 1 };
    if (!within) {
      found({ share: "music", entries: [entry] });
      found({ share: "work", entries: [entry], unfinished: true });
    } else {
      await new Promise((done) => (finish = done));
      found({ share: "work", entries: [entry] });
    }
  };
  const input = target.querySelector('input[type="search"]');
  input.value = "song";
  input.dispatchEvent(new Event("input", { bubbles: true }));
  await new Promise((done) => setTimeout(done, 300));
  await settle();
  assert.match(target.textContent, /Not everything in work/);
  assert.equal(target.querySelectorAll(".entry").length, 2);
  finish();
  await settle();
  assert.doesNotMatch(target.textContent, /Not everything/);
  assert.equal(target.querySelectorAll(".entry").length, 2);
  assert.deepEqual(calls, [undefined, { share: "work", path: "", retry: "true" }]);
  unmount(app);

  // Loaded again, the page opens the same folder or says that it is gone, never another one.
  const list = api.list;
  const reload = async (share, path) => {
    win.sessionStorage.setItem("enzimos-files-place", JSON.stringify({ account: "", share, path, snapshot: null, bin: false, inside: true, order: { sort: "name" } }));
    const again = mount(Files, { target, props: { api } });
    await settle();
    const shown = [target.querySelector(".crumbs").textContent.trim(), target.querySelector(".finder").textContent];
    unmount(again);
    return shown;
  };
  api.list = async (name, folder) => {
    if (folder === "gone") throw new ApiFailure(404, "not-found", "no such file or folder");
    return list(name, folder);
  };
  let [crumbs, text] = await reload("work", "a/b");
  assert.match(crumbs, /^work\s*a\s*b$/);
  assert.match(text, /a file in work/);
  [crumbs, text] = await reload("work", "gone");
  assert.match(crumbs, /^work\s*gone$/);
  assert.match(text, /can’t be found/);
  [crumbs, text] = await reload("films", "a");
  assert.match(crumbs, /^films\s*a$/);
  assert.match(text, /can't be opened any more/);
  assert.equal(win.sessionStorage.getItem("enzimos-files-place"), null, "only a page loaded again goes back there");
});
