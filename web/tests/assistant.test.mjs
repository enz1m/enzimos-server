import test from "node:test";
import assert from "node:assert/strict";
import { mkdtemp, rm, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join, resolve } from "node:path";
import { pathToFileURL } from "node:url";
import { Window } from "happy-dom";
import { build } from "vite";
import { svelte } from "@sveltejs/vite-plugin-svelte";

test("a question stays in its chat until the chat can be read again", async (t) => {
  const root = resolve(import.meta.dirname, "..");
  const dir = await mkdtemp(join(tmpdir(), "assistant-test-"));
  t.after(() => rm(dir, { recursive: true, force: true }));
  const entry = join(dir, "entry.js");
  await writeFile(entry, `export { mount, unmount } from "svelte";\nexport { default as Assistant } from ${JSON.stringify(join(root, "src/lib/assistant/Assistant.svelte"))};\n`);
  await build({
    configFile: false, root, logLevel: "silent", plugins: [svelte()],
    build: { outDir: join(dir, "dist"), minify: false, lib: { entry, formats: ["es"], fileName: () => "bundle.mjs" } },
  });

  const window = new Window({ url: "https://localhost/" });
  for (const name of Object.getOwnPropertyNames(window))
    if (/^(HTML|SVG|Element|Node|Text|Comment|Document|Event|MutationObserver)/.test(name) || !(name in globalThis))
      Object.defineProperty(globalThis, name, { value: window[name], configurable: true, writable: true });
  Object.defineProperty(globalThis, "window", { value: window, configurable: true });
  globalThis.matchMedia = () => ({ matches: false });

  const items = [{ id: 1, at: 1, entry: { kind: "answer", text: "Before", links: [] } }];
  let broken = false;
  const client = {
    overview: async () => ({ problem: null, models: [{ id: "m", title: "Model" }], defaultModel: "m", chats: [] }),
    chat: async () => {
      if (broken) throw new Error("away");
      return { id: "c", title: "Chat", items: [...items], running: false, checking: false, partial: "" };
    },
    send: async ({ text }) => {
      broken = true;
      items.push({ id: 2, at: 1, entry: { kind: "user", text } });
      return { chat: "c" };
    },
  };
  const { mount, unmount, Assistant } = await import(pathToFileURL(join(dir, "dist/bundle.mjs")).href);
  const target = window.document.createElement("div");
  window.document.body.append(target);
  const app = mount(Assistant, { target, props: { client, chatId: "c", onclose() {}, onnavigate() {} } });
  t.after(async () => { await unmount(app); await window.happyDOM.close(); });
  const until = async (ready) => {
    for (let i = 0; i < 300 && !ready(); i++) await new Promise((r) => setTimeout(r, 10));
    assert.ok(ready(), target.textContent);
  };
  const said = () => [...target.querySelectorAll(".me")].map((e) => e.textContent);

  await until(() => target.querySelector(".answer"));
  const field = target.querySelector("textarea");
  field.value = "Is Photos running?";
  field.dispatchEvent(new window.Event("input", { bubbles: true }));
  await until(() => !target.querySelector(".send").disabled);
  target.querySelector(".send").click();
  await until(() => target.querySelector("[role=alert]"));
  assert.deepEqual(said(), ["Is Photos running?"]);
  items.push({ id: 3, at: 1, entry: { kind: "answer", text: "Yes.", links: [] } });
  broken = false;
  await until(() => target.querySelectorAll(".answer").length === 2);
  assert.deepEqual(said(), ["Is Photos running?"]);
  assert.equal(target.querySelector("[role=alert]"), null);
});
