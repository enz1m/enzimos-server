<script lang="ts">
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
      error = "Terminal closed or disconnected.";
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
      term.onData(input => {
        for (const chunk of input.match(/[\s\S]{1,900}/gu) ?? []) {
          queue = queue.then(async () => { if (!ended) await send("input", {input: chunk}); }).catch(failed);
        }
      });
      term.onResize(({rows, cols}) => { void send("resize", {rows, cols}).catch(failed); });
      const resize = new ResizeObserver(() => fit.fit());
      resize.observe(host);
      fit.fit();
      term.focus();
      const heartbeat = setInterval(() => { void send("heartbeat").catch(failed); }, 10000);
      dispose = () => { clearInterval(heartbeat); resize.disconnect(); term.dispose(); };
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
<div class="bar"><strong>Terminal</strong><Badge tone={root ? "warning" : "neutral"}>{root ? "Full access (root)" : "Sandbox"}</Badge>
  <Button onclick={close}>Close terminal</Button></div>
{#if error}<p role="alert">{error}</p>{/if}
<div class="terminal" bind:this={host}></div>
<style>
  .bar { display:flex; gap:12px; align-items:center; }
  .terminal { padding:12px; height:clamp(280px, 52vh, 640px); min-width:0; background:#000; border-radius:var(--enz-shape-field); }
</style>
