<script lang="ts">
  import { t } from "../lib/i18n";
  import { onMount } from "svelte";
  import { api } from "../lib/api/client";
  import { Button, Badge } from "../lib/ui";
  import "@xterm/xterm/css/xterm.css";
  let { id, root, close }: { id: string; root: boolean; close: () => void } = $props();
  let host: HTMLDivElement;
  let error = $state("");
  onMount(() => {
    let ended = false;
    let dispose = () => {};
    const send = (action: string, extra = {}) => api.automation<{bytes: string}>({action: "terminal-" + action, id, ...extra});
    function end() {
      if (ended) return;
      ended = true;
      dispose();
      void send("close").catch(() => {});
    }
    function failed() {
      if (ended) return;
      error = t("ui-terminal-terminal-closed-or-disconnected");
      end();
    }
    async function setup() {
      const [{Terminal}, {FitAddon}] = await Promise.all([import("@xterm/xterm"), import("@xterm/addon-fit")]);
      if (ended) return;
      const term = new Terminal({ scrollback: 500, fontSize: 14, linkHandler: {activate() {}} });
      const fit = new FitAddon();
      term.loadAddon(fit);
      term.open(host);
      for (const id of [8, 52]) term.parser.registerOscHandler(id, () => true);
      let queue = Promise.resolve();
      // Protocol replies and keystrokes share onData. Only actual
      // keyboard and paste events extend the input deadline.
      let lastActivity = -Infinity;
      function activity(event: Event) {
        if (!event.isTrusted || performance.now() - lastActivity < 1000) return;
        lastActivity = performance.now();
        void send("activity").catch(failed);
      }
      term.onKey(({domEvent}) => activity(domEvent));
      host.addEventListener("paste",activity,true);
      term.onData(input => {
        for (const chunk of input.match(/[\s\S]{1,900}/gu) ?? []) {
          queue = queue.then(async () => { if (!ended) await send("reply", {input: chunk}); }).catch(failed);
        }
      });
      term.onResize(({rows, cols}) => { void send("resize", {rows, cols}).catch(failed); });
      const resize = new ResizeObserver(() => fit.fit());
      resize.observe(host);
      fit.fit();
      term.focus();
      const heartbeat = setInterval(() => { void send("heartbeat").catch(failed); }, 10000);
      dispose = () => { host.removeEventListener("paste",activity,true); clearInterval(heartbeat); resize.disconnect(); term.dispose(); };
      while (!ended) {
        const {bytes} = await send("read");
        if (ended) break;
        if (bytes) term.write(Uint8Array.from(atob(bytes), c => c.charCodeAt(0)));
        else await new Promise(resolve => setTimeout(resolve, 120));
      }
    }
    void setup().catch(failed);
    return end;
  });
</script>
<div class="bar"><strong>{t("ui-automation-terminal")}</strong><Badge tone={root ? "warning" : "neutral"}>{root ? t("ui-automation-full-access-root") : t("ui-automation-sandbox")}</Badge>
  <Button onclick={close}>{t("ui-terminal-close-terminal")}</Button></div>
{#if error}<p role="alert">{error}</p>{/if}
<div class="terminal" bind:this={host}></div>
<style>
  .bar { display:flex; gap:12px; align-items:center; }
  .terminal { padding:12px; height:clamp(280px, 52vh, 640px); min-width:0; background:#000; border-radius:var(--enz-shape-field); }
</style>
