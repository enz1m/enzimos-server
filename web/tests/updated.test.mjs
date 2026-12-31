import assert from "node:assert/strict";
import { test } from "node:test";
import { Window } from "happy-dom";

test("a page from before an update loads itself again once, when nothing can be lost", async (t) => {
  const win = new Window({ url: "https://localhost/apps" });
  const page = (script) => `<html><head><script type="module" src="/assets/${script}.js"></script></head><body></body></html>`;
  let served = "old";
  Object.assign(globalThis, {
    document: win.document,
    location: win.location,
    sessionStorage: win.sessionStorage,
    Element: win.Element,
    DOMParser: win.DOMParser,
    addEventListener: win.addEventListener.bind(win),
    removeEventListener: win.removeEventListener.bind(win),
    fetch: async () => new Response(page(served)),
  });
  win.document.write(page("old"));
  t.mock.timers.enable({ apis: ["Date"], now: 1_000_000 });
  const { holdPage, shouldLoadAgain, watchInput } = await import("../src/lib/updated.ts");
  const stop = watchInput();
  const later = () => t.mock.timers.tick(60_000);

  assert.equal(await shouldLoadAgain(), false, "the same page");
  served = "new";

  const release = holdPage();
  assert.equal(await shouldLoadAgain(), false, "an upload or an answer");
  release();

  const dialog = win.document.body.appendChild(win.document.createElement("dialog"));
  dialog.setAttribute("open", "");
  assert.equal(await shouldLoadAgain(), false, "an open dialog");
  dialog.remove();

  const field = win.document.body.appendChild(win.document.createElement("input"));
  field.dispatchEvent(new win.Event("focusin", { bubbles: true }));
  field.value = "half a na";
  later();
  assert.equal(await shouldLoadAgain(), false, "a form that isn't saved");
  field.value = "";
  field.dispatchEvent(new win.Event("input", { bubbles: true }));
  assert.equal(await shouldLoadAgain(), false, "someone is busy here");
  later();

  assert.equal(await shouldLoadAgain(), true);
  assert.equal(await shouldLoadAgain(), false, "the old page came back");
  served = "newer";
  assert.equal(await shouldLoadAgain(), true);
  stop();
  await win.happyDOM.close();
});
