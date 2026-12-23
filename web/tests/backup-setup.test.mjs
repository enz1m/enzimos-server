import test from "node:test";
import assert from "node:assert/strict";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { fileURLToPath, pathToFileURL } from "node:url";
import { Window } from "happy-dom";
import { build } from "vite";
import { svelte } from "@sveltejs/vite-plugin-svelte";

const here = path.dirname(fileURLToPath(import.meta.url));
const root = path.resolve(here, "..");

test("setting up backups shows the key first, and asks for the old one when the place already holds a backup", async () => {
  const outDir = fs.mkdtempSync(path.join(os.tmpdir(), "enzimos-backups-dlg-test-"));
  const origSetTimeout = globalThis.setTimeout;
  const origFetch = globalThis.fetch;
  try {
    const entry = path.join(outDir, "entry.js");
    fs.writeFileSync(
      entry,
      `export { mount, unmount, flushSync } from "svelte";
export { default as SetupDialog } from ${JSON.stringify(path.join(root, "src/lib/backups/SetupDialog.svelte"))};
`,
    );
    await build({
      configFile: false,
      root,
      logLevel: "silent",
      plugins: [svelte()],
      build: {
        outDir: path.join(outDir, "dist"),
        emptyOutDir: true,
        minify: false,
        lib: {
          entry,
          formats: ["es"],
          fileName: () => "bundle.mjs",
        },
      },
    });

    const win = new Window({ url: "https://localhost/" });
    // Polyfill showModal / close on HTMLDialogElement for happy-dom.
    win.HTMLDialogElement.prototype.showModal = function () {
      this.open = true;
    };
    win.HTMLDialogElement.prototype.close = function () {
      this.open = false;
    };

    const calls = [];
    const madeKey = "AAAAAAAA-BBBBBBBB-CCCCCCCC-DDDDDDDD";

    const globals = {
      window: win,
      document: win.document,
      navigator: win.navigator,
      HTMLElement: win.HTMLElement,
      HTMLInputElement: win.HTMLInputElement,
      HTMLTextAreaElement: win.HTMLTextAreaElement,
      HTMLSelectElement: win.HTMLSelectElement,
      HTMLDialogElement: win.HTMLDialogElement,
      HTMLMediaElement: win.HTMLMediaElement,
      SVGElement: win.SVGElement,
      Node: win.Node,
      Element: win.Element,
      DocumentFragment: win.DocumentFragment,
      Comment: win.Comment,
      Text: win.Text,
      Event: win.Event,
      CustomEvent: win.CustomEvent,
      MouseEvent: win.MouseEvent,
      InputEvent: win.InputEvent,
      KeyboardEvent: win.KeyboardEvent,
      MutationObserver: win.MutationObserver,
      customElements: win.customElements,
      CSS: win.CSS ?? { escape: (s) => s.replace(/[^a-zA-Z0-9_-]/g, "\\$&") },
      requestAnimationFrame: (cb) => origSetTimeout(cb, 0),
      cancelAnimationFrame: (id) => clearTimeout(id),
      setTimeout: (cb, ms, ...args) => origSetTimeout(cb, Math.min(ms ?? 0, 5), ...args),
      fetch: async (_url, init) => {
        const body = init?.body ? JSON.parse(init.body) : {};
        calls.push(body);
        const payload = {
          places: [{ path: "/srv/enzimos-mounts/disk", name: "disk", disk: true, total: 2e12, free: 1e12 }],
          key: { key: madeKey },
          init: { id: "dest-2", job: { id: "job-1", action: "init", done: false } },
          status: { id: "dest-2", job: { id: "job-1", action: "init", done: true, error: "taken", occupied: true } },
          connect: { id: "dest-3", job: { id: "job-2", action: "connect", done: true, error: null } },
        }[body.action];
        return {
          ok: true,
          status: 200,
          headers: { get: () => "application/json" },
          json: async () => payload,
          text: async () => JSON.stringify(payload),
        };
      },
    };
    const saved = {};
    for (const [k, v] of Object.entries(globals)) {
      saved[k] = globalThis[k];
      Object.defineProperty(globalThis, k, { value: v, configurable: true, writable: true });
    }

    try {
      const mod = await import(pathToFileURL(path.join(outDir, "dist/bundle.mjs")).href);
      const target = win.document.createElement("div");
      win.document.body.appendChild(target);

      let changed = 0;
      const comp = mod.mount(mod.SetupDialog, {
        target,
        props: {
          open: true,
          adding: true,
          sources: [
            { id: "share:Docs", path: "/srv/pools/tank/docs", writable: true, bytes: 5e9 },
            { id: "vm:toy", path: "/srv/pools/tank/vms/toy", writable: false, bytes: 8e9 },
          ],
          onchanged: () => (changed += 1),
        },
      });
      const settle = async () => {
        for (let i = 0; i < 6; i++) await new Promise((r) => origSetTimeout(r, 5));
        mod.flushSync();
      };
      const press = async (text) => {
        const button = Array.from(target.querySelectorAll("button")).find((b) => b.textContent.trim() === text);
        assert.ok(button && !button.disabled, `cannot press ${text}`);
        button.click();
        await settle();
      };
      const type = (value) => {
        const input = target.querySelector(".stack .field input, .stack input[type=password], .stack input[type=text]");
        input.value = value;
        input.dispatchEvent(new win.Event("input", { bubbles: true }));
        mod.flushSync();
      };
      await settle();
      await press("Next");
      const machine = Array.from(target.querySelectorAll(".what")).find((row) => row.textContent.includes("1 virtual machine"));
      machine.querySelector("input").click();
      await press("Next");
      type("dashboard");
      await press("Next");
      assert.ok(!target.textContent.includes("AAAAAAAA"), "the key is hidden at first");
      await press("Show");
      assert.ok(target.textContent.includes("AAAAAAAA"));
      await press("I kept it, start the backup");
      const init = calls.find((c) => c.action === "init");
      assert.deepEqual([init.ownKey, init.addDestination, init.plan.all, init.plan.except], [true, true, true, ["vm:toy"]]);
      assert.equal(init.plan.endpoint, "/srv/enzimos-mounts/disk/server-backup");
      assert.ok(!JSON.stringify(init).includes(madeKey));
      assert.equal(calls.find((c) => c.action === "status").destinationId, "dest-2");

      type("old key");
      await press("Open the backup");
      assert.equal(calls.find((c) => c.action === "connect").plan.password, "old key");
      assert.equal(changed, 1);
      assert.equal(target.querySelector("dialog").open, false);

      mod.unmount(comp);
    } finally {
      for (const [k, v] of Object.entries(saved)) {
        if (v === undefined) delete globalThis[k];
        else Object.defineProperty(globalThis, k, { value: v, configurable: true, writable: true });
      }
      globalThis.setTimeout = origSetTimeout;
      globalThis.fetch = origFetch;
    }
  } finally {
    fs.rmSync(outDir, { recursive: true, force: true });
  }
});
