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

test("adding a failing second destination polls its destinationId, keeps dialog open and inputs intact, and shows the real error", async () => {
  const outDir = fs.mkdtempSync(path.join(os.tmpdir(), "enzimos-backups-dlg-test-"));
  const origSetTimeout = globalThis.setTimeout;
  const origFetch = globalThis.fetch;
  try {
    const entry = path.join(outDir, "entry.js");
    fs.writeFileSync(
      entry,
      `export { mount, unmount, flushSync } from "svelte";
export { default as ManageDialogs } from ${JSON.stringify(path.join(root, "src/lib/backups/ManageDialogs.svelte"))};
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

    const statusCalls = [];
    const connectCalls = [];
    const realError = "InvalidAccessKeyId: the R2 access key is invalid";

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
        let payload = {};
        if (body.action === "connect") {
          connectCalls.push(body);
          payload = {
            id: "dest-r2-2",
            job: { id: "job-2", action: "connect", done: false },
          };
        } else if (body.action === "status") {
          statusCalls.push(body);
          if (body.destinationId === "dest-r2-2") {
            payload = {
              id: "dest-r2-2",
              job: { id: "job-2", action: "connect", done: true, error: realError },
            };
          } else {
            // Default SFTP destination's finished job — what un-scoped polling wrongly returned.
            payload = {
              id: "default",
              plan: {
                kind: "sftp",
                endpoint: "sftp://backup.example.com:22/srv/backups",
                policy: { sources: ["config"], keep: 14, limit: 0, hour: 3 },
              },
              job: { id: "job-1", action: "backup", done: true, error: null },
            };
          }
        }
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

      let onchangedCount = 0;
      const comp = mod.mount(mod.ManageDialogs, {
        target,
        props: {
          active: "cloud",
          cloudPreset: "r2",
          cloudMode: "add",
          storage: null,
          datasetSnapshots: {},
          smartFolders: [],
          cloudStatus: {
            id: "default",
            plan: {
              kind: "sftp",
              endpoint: "sftp://backup.example.com:22/srv/backups",
              policy: { sources: ["config"], keep: 14, limit: 0, hour: 3 },
            },
            job: { id: "job-1", action: "backup", done: true, error: null },
          },
          cloudSources: [],
          appInventory: null,
          appNames: {},
          peers: [],
          onchanged: () => {
            onchangedCount += 1;
          },
        },
      });
      mod.flushSync();

      const setField = (labelText, value) => {
        const label = Array.from(target.querySelectorAll("label")).find((l) =>
          l.textContent?.includes(labelText),
        );
        assert.ok(label, `missing label: ${labelText}`);
        const id = label.getAttribute("for");
        const input = target.querySelector(`#${CSS.escape(id)}`);
        assert.ok(input, `missing input for: ${labelText}`);
        input.value = value;
        input.dispatchEvent(new win.Event("input", { bubbles: true }));
        mod.flushSync();
        return input;
      };

      const endpointVal = "https://acct123.r2.cloudflarestorage.com/my-bucket/server";
      const accessVal = "AKIA-WRONG-KEY";
      const secretVal = "wrong-secret-key";
      const repoPassVal = "super-secret-repo-pass-123";
      const dashPassVal = "admin-dashboard-pass";

      const endpointInput = setField("Repository URL", endpointVal);
      const accessInput = setField("Access key ID", accessVal);
      const secretInput = setField("Secret access key", secretVal);
      const repoPassInput = setField("Repository password", repoPassVal);
      const dashPassInput = setField("Dashboard password", dashPassVal);

      const connectBtn = Array.from(target.querySelectorAll("button")).find(
        (b) => b.textContent?.trim() === "Connect existing",
      );
      assert.ok(connectBtn, "Connect existing button missing");
      assert.equal(connectBtn.disabled, false, "Connect existing should be enabled");

      connectBtn.click();
      // Wait for async polling loop to complete.
      for (let i = 0; i < 40; i++) {
        await new Promise((r) => origSetTimeout(r, 10));
        mod.flushSync();
        const alertEl = target.querySelector('[role="alert"]');
        if (alertEl?.textContent?.includes(realError)) break;
      }

      assert.equal(connectCalls.length, 1);
      assert.equal(connectCalls[0].addDestination, true);
      assert.ok(statusCalls.length >= 1, "expected status poll calls");
      assert.equal(
        statusCalls[0].destinationId,
        "dest-r2-2",
        "status poll must include destinationId from initial reply",
      );

      // Dialog stays open, inputs are preserved, real error is shown, and onchanged was NOT fired.
      const dialog = target.querySelector("dialog");
      assert.ok(dialog?.open, "dialog must stay open after second destination failure");
      assert.equal(endpointInput.value, endpointVal, "endpoint input must be kept");
      assert.equal(accessInput.value, accessVal, "access key input must be kept");
      assert.equal(secretInput.value, secretVal, "secret key input must be kept");
      assert.equal(repoPassInput.value, repoPassVal, "repo password input must be kept");
      assert.equal(dashPassInput.value, dashPassVal, "dashboard password input must be kept");
      const alertEl = target.querySelector('[role="alert"]');
      assert.ok(
        alertEl?.textContent?.includes(realError),
        `expected real error in alert, got: ${alertEl?.textContent}`,
      );
      assert.equal(onchangedCount, 0, "onchanged should not fire when connect fails");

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
