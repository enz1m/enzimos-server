<script lang="ts">
  // One terminal. What it shows comes from hostile code: it goes into xterm as
  // bytes, and nowhere else.
  import { onMount } from "svelte";
  import { ApiFailure } from "../api/client";
  import { t } from "../i18n";
  import { Button } from "../ui";
  import { source } from "./source";
  import { explain } from "./texts";

  export type Status = "connecting" | "connected" | "closed" | "failed";
  let { id, shown, status = $bindable("connecting") }: { id: string; shown: boolean; status?: Status } = $props();
  let host = $state<HTMLDivElement>();
  let problem = $state("");
  let focus = () => {};
  let end = () => {};
  $effect(() => {
    if (shown && status === "connected") focus();
  });

  async function connect() {
    end();
    let ended = false;
    const cleanups: (() => void)[] = [];
    end = () => {
      ended = true;
      for (const cleanup of cleanups.splice(0)) cleanup();
    };
    status = "connecting";
    problem = "";
    try {
      const { openTerminal } = await import("../xterm");
      if (ended || !host) return;
      const { term, fit, dispose } = openTerminal(host, {
        scrollback: 5000,
        fontSize: 13,
        fontFamily: getComputedStyle(host).fontFamily,
        cursorBlink: true,
        theme: { background: "#111114", foreground: "#e6e6eb" },
      });
      cleanups.push(dispose);
      fit();
      const socket = await source.terminal(id, term.rows, term.cols);
      if (ended) return socket.close();
      cleanups.push(() => socket.close());
      socket.binaryType = "arraybuffer";
      const tell = (note: unknown) => socket.readyState === 1 && socket.send(JSON.stringify(note));
      socket.onopen = () => tell({ size: [term.rows, term.cols] });
      socket.onmessage = ({ data }) => {
        if (ended || !(data instanceof ArrayBuffer)) return;
        status = "connected";
        term.write(new Uint8Array(data), () => tell({ drawn: data.byteLength }));
      };
      socket.onclose = ({ code, reason }) => {
        if (ended) return;
        status = code === 1000 || code === 1005 ? "closed" : "failed";
        if (code === 4000) problem = explain(new ApiFailure(409, reason, ""));
      };
      const encoder = new TextEncoder();
      term.onData((typed) => {
        const all = encoder.encode(typed);
        for (let at = 0; at < all.length && socket.readyState === 1; at += 32768) socket.send(all.subarray(at, at + 32768));
      });
      term.onResize(({ rows, cols }) => tell({ size: [rows, cols] }));
      // The terminal's own answers are typed bytes too; only a person counts.
      let last = -Infinity;
      const typed = (e: Event) => {
        if (!e.isTrusted || performance.now() - last < 5000) return;
        last = performance.now();
        tell("typed");
      };
      term.onKey(({ domEvent }) => typed(domEvent));
      host.addEventListener("paste", typed, true);
      const element = host;
      cleanups.push(() => element.removeEventListener("paste", typed, true));
      focus = () => term.focus();
    } catch (e) {
      if (ended) return;
      status = "failed";
      problem = explain(e);
    }
  }

  onMount(() => {
    void connect();
    return () => end();
  });
</script>

<div class="view" class:hidden={!shown}>
  <div class="host" bind:this={host}></div>
  {#if status !== "connected"}
    <div class="over" role="status">
      <p>{problem || t(`vm-console-${status}`)}</p>
      {#if status !== "connecting"}<Button onclick={connect}>{t("vm-console-reconnect")}</Button>{/if}
    </div>
  {/if}
</div>

<style>
  .view { position: absolute; inset: 0; padding: 12px; background: #111114; }
  .hidden { visibility: hidden; }
  .host { width: 100%; height: 100%; font-family: var(--enz-font-mono), ui-monospace, monospace; }
  /* xterm draws its own scrollbar in front of this one, which can show at the edge. */
  .host :global(.xterm-viewport) { overflow: hidden; }
  .over { position: absolute; inset: 0; display: grid; place-content: center; justify-items: center; gap: 12px; padding: 24px; text-align: center; color: #c8c8cc; background: rgb(17 17 20 / 0.85); }
  .over p { margin: 0; max-width: 44ch; }
</style>
