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
const outDir = fs.mkdtempSync(path.join(os.tmpdir(), "enzimos-custom-apps-test-"));

try {
  const entry = path.join(outDir, "entry.js");
  fs.writeFileSync(
    entry,
    `export { mount, unmount, flushSync } from "svelte";\nexport { default as CustomApps } from ${JSON.stringify(path.join(root, "src/pages/apps/CustomApps.svelte"))};\nexport { default as CustomDetail } from ${JSON.stringify(path.join(root, "src/pages/apps/CustomDetail.svelte"))};\n`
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
  const reviewRequests = [];
  const sampleApp = {
    id: "c123",
    revision: "rev-2",
    desired: true,
    previousDefinition: true,
    state: { code: "running" },
    plan: {
      id: "c123",
      full: false,
      users: { web: 10001 },
      secret_versions: {},
      images: {
        web: {
          registry: "docker.io",
          repository: "library/busybox",
          reference: "1.37",
          config: "sha256:aaa",
          manifest: "sha256:bbb",
          index: "sha256:ccc",
          entrypoint: [],
          command: ["sh"],
          health: false,
        },
      },
      stack: {
        version: 1,
        name: "RetainedApp",
        pool: "tank",
        dataGib: 10,
        registries: [],
        services: {
          web: {
            image: "busybox:1.37",
            environment: {},
            secrets: [],
            mounts: [],
            ports: [{ hostIp: "0.0.0.0", published: 8080, target: 80, protocol: "tcp" }],
            devices: [],
            dependsOn: [],
            privileged: false,
            hostNetwork: false,
            hostPid: false,
            hostIpc: false,
            rootUser: false,
            memoryMib: 128,
            pids: 64,
            cpus: 1,
            scratchMib: 32,
          },
        },
      },
    },
  };
  const globals = {
    window: win,
    document: win.document,
    navigator: win.navigator,
    location: win.location,
    customElements: win.customElements,
    HTMLMediaElement: win.HTMLMediaElement,
    HTMLElement: win.HTMLElement,
    HTMLInputElement: win.HTMLInputElement,
    HTMLTextAreaElement: win.HTMLTextAreaElement,
    HTMLSelectElement: win.HTMLSelectElement,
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
    requestAnimationFrame: (cb) => setTimeout(cb, 0),
    cancelAnimationFrame: (id) => clearTimeout(id),
    fetch: async (_url, init) => {
      const body = init?.body ? JSON.parse(init.body) : {};
      if (body.action === "custom-review") {
        reviewRequests.push(body);
        if (body.previous_definition && !body.confirm_reuse?.includes("uploads")) {
          const err = {
            code: "custom-app",
            message: JSON.stringify({ code: "data-exists", detail: "uploads" }),
          };
          return {
            ok: false,
            status: 409,
            headers: { get: () => "application/json" },
            json: async () => err,
            text: async () => JSON.stringify(err),
          };
        }
        const ok = {
          ticket: "t-rollback",
          revision: "rev-3",
          plan: {
            ...sampleApp.plan,
            stack: {
              ...sampleApp.plan.stack,
              services: {
                web: {
                  ...sampleApp.plan.stack.services.web,
                  secrets: ["API_KEY"],
                  mounts: [
                    { kind: "data", source: "uploads", target: "/uploads", readOnly: false },
                  ],
                },
              },
            },
          },
          previous: sampleApp.plan,
        };
        return {
          ok: true,
          status: 200,
          headers: { get: () => "application/json" },
          json: async () => ok,
          text: async () => JSON.stringify(ok),
        };
      }
      const list = [];
      return {
        ok: true,
        status: 200,
        headers: { get: () => "application/json" },
        json: async () => list,
        text: async () => JSON.stringify(list),
      };
    },
  };
  for (const [k, v] of Object.entries(globals)) {
    Object.defineProperty(globalThis, k, { value: v, configurable: true, writable: true });
  }

  const mod = await import(pathToFileURL(path.join(outDir, "dist/bundle.mjs")).href);
  const { mount, unmount, flushSync, CustomApps, CustomDetail } = mod;
  const target = win.document.createElement("div");
  win.document.body.appendChild(target);
  const inventory = { apps: [sampleApp], pools: ["tank"], shares: ["media"], enabled: true };
  const open = (task) => mount(CustomApps, { target, props: { inventory, task, onclose: () => {} } });
  let app = open({ kind: "add" });
  await new Promise((r) => setTimeout(r, 20));
  flushSync();

  const button = (label) => {
    const el = [...target.querySelectorAll("button")].find(
      (b) => b.textContent?.trim() === label
    );
    assert.ok(el, `button "${label}" not found`);
    return el;
  };
  const inputByLabel = (text) => {
    const label = [...target.querySelectorAll("label")].find((l) => l.textContent?.trim() === text);
    assert.ok(label, `label "${text}" not found`);
    return win.document.getElementById(label.getAttribute("for"));
  };
  const folders = () => target.querySelectorAll('[aria-label="Remove folder"]').length;
  const setVal = (el, value) => {
    el.value = value;
    el.dispatchEvent(new win.Event("input", { bubbles: true }));
    el.dispatchEvent(new win.Event("change", { bubbles: true }));
    flushSync();
  };

  // Only a running app can be opened.
  const facts = (state) => {
    const at = win.document.createElement("div");
    const view = mount(CustomDetail, {
      target: at,
      props: { app: { ...sampleApp, state }, homes: [], part: "facts", onreview() {}, onreplace() {}, onlogs() {} },
    });
    flushSync();
    const link = at.querySelector("a")?.getAttribute("href");
    unmount(view);
    return link;
  };
  assert.ok(facts({ code: "running" }));
  assert.equal(facts({ code: "stopped" }), undefined);

  button("Use an example").click();
  flushSync();
  button("Continue").click();
  flushSync();
  assert.equal(inputByLabel("App name").value, "Busybox");

  button("Add folder").click();
  flushSync();
  assert.equal(folders(), 1, "Add folder must render a new row after import");
  setVal(inputByLabel("Name"), "webdata");
  button("Review").click();
  flushSync();
  assert.equal(reviewRequests.length, 0, "A folder without a path must not be sent");
  setVal(inputByLabel("Where the app sees it"), "/www");
  target.querySelector('[aria-label="Remove folder"]').click();
  flushSync();
  assert.equal(folders(), 0);

  setVal(inputByLabel("App image"), "quay.io/example/demo:1");
  assert.ok(target.textContent.includes("Download it from quay.io"), "Another registry needs consent");
  setVal(inputByLabel("App image"), "busybox:1.37");
  assert.ok(!target.textContent.includes("Download it from quay.io"));

  // Going back to the previous version asks before it uses data that is still there.
  unmount(app);
  app = open({ kind: "review", app: sampleApp, prior: true });
  await new Promise((r) => setTimeout(r, 20));
  flushSync();
  assert.equal(reviewRequests.length, 1);
  assert.equal(reviewRequests[0].previous_definition, true);
  assert.equal("stack" in reviewRequests[0], false);
  assert.equal("secrets" in reviewRequests[0], false);
  assert.ok(target.textContent.includes("uploads"));
  button("Use this data").click();
  await new Promise((r) => setTimeout(r, 20));
  flushSync();
  assert.equal(reviewRequests.length, 2);
  assert.equal(reviewRequests[1].id, "c123");
  assert.equal(reviewRequests[1].revision, "rev-2");
  assert.equal(reviewRequests[1].previous_definition, true);
  assert.deepEqual(reviewRequests[1].confirm_reuse, ["uploads"]);
  assert.equal("stack" in reviewRequests[1], false);
  assert.ok(target.textContent.includes("previous version of RetainedApp") && target.textContent.includes("API_KEY"));

  unmount(app);
  await win.happyDOM.close();
  console.log("CustomApps component reactivity checks passed");
} finally {
  fs.rmSync(outDir, { recursive: true, force: true });
}
