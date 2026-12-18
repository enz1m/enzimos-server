<script lang="ts">
  // The VM's screen in the browser (noVNC). The dashboard gets a single-use
  // ticket, then relays the VM's VNC socket over its own HTTPS WebSocket;
  // no VNC port is open on the server.
  import { onMount } from "svelte";
  import { describe } from "../errors";
  import { t } from "../i18n";
  import { Button, Icon } from "../ui";
  import { source } from "./source";

  type Rfb = import("@novnc/novnc").default;
  let { name, running }: { name: string; running: boolean } = $props();
  let screen = $state<HTMLDivElement>();
  let frame = $state<HTMLDivElement>();
  let status = $state<"idle" | "connecting" | "connected" | "closed" | "failed">("idle");
  let error = $state("");
  let rfb: Rfb | null = null;

  async function connect() {
    if (!screen || !running) return;
    rfb?.disconnect();
    status = "connecting";
    error = "";
    try {
      const { ticket } = await source.consoleTicket(name);
      // Loaded on demand: most visits never open a console.
      const { default: RFB } = await import("@novnc/novnc");
      const scheme = location.protocol === "https:" ? "wss" : "ws";
      const url = `${scheme}://${location.host}/api/v1/vms/${encodeURIComponent(name)}/console/ws?ticket=${encodeURIComponent(ticket)}`;
      const client = new RFB(screen, url, { wsProtocols: ["binary"] });
      client.scaleViewport = true;
      client.resizeSession = false;
      client.background = "transparent";
      client.addEventListener("connect", () => {
        status = "connected";
        client.focus();
      });
      client.addEventListener("disconnect", (e) => {
        const clean = (e as CustomEvent<{ clean: boolean }>).detail?.clean;
        status = clean ? "closed" : "failed";
        if (!clean) error = t("vm-console-lost");
        if (rfb === client) rfb = null;
      });
      rfb = client;
    } catch (e) {
      status = "failed";
      error = describe(e);
    }
  }

  function fullscreen() {
    if (document.fullscreenElement) document.exitFullscreen();
    else frame?.requestFullscreen?.();
  }

  onMount(() => {
    connect();
    return () => rfb?.disconnect();
  });
</script>

<div class="console">
  <div class="bar">
    <span class="status">
      <span class="dot {status}"></span>
      {t(`vm-console-${running ? status : "off"}`)}
    </span>
    <div class="buttons">
      <Button icon="key-round" disabled={status !== "connected"} onclick={() => rfb?.sendCtrlAltDel()}>{t("vm-console-cad")}</Button>
      <Button icon="maximize" disabled={status !== "connected"} onclick={fullscreen}>{t("vm-console-fullscreen")}</Button>
      {#if running && (status === "closed" || status === "failed")}
        <Button icon="refresh-cw" onclick={connect}>{t("vm-console-reconnect")}</Button>
      {/if}
    </div>
  </div>
  <div class="frame" bind:this={frame}>
    <div class="screen" bind:this={screen}></div>
    {#if !running}
      <div class="placeholder"><Icon name="power" size={28} /><p>{t("vm-console-stopped")}</p></div>
    {:else if status !== "connected"}
      <div class="placeholder">
        {#if status === "connecting"}<p>{t("vm-console-connecting")}</p>{:else if error}<p>{error}</p>{/if}
      </div>
    {/if}
  </div>
  <p class="hint">{t("vm-console-hint")}</p>
</div>

<style>
  .console { display: flex; flex-direction: column; gap: var(--enz-space-4); }
  .bar { display: flex; flex-wrap: wrap; justify-content: space-between; align-items: center; gap: var(--enz-space-4); }
  .buttons { display: flex; flex-wrap: wrap; gap: var(--enz-space-3); }
  .status { display: flex; align-items: center; gap: var(--enz-space-3); color: var(--enz-text-muted); font-size: var(--enz-text-label); }
  .dot { width: 8px; height: 8px; border-radius: 50%; background: var(--enz-text-subtle); }
  .dot.connected { background: var(--enz-success); }
  .dot.connecting { background: var(--enz-warning); }
  .dot.failed { background: var(--enz-error); }
  .frame { position: relative; aspect-ratio: 16 / 10; width: 100%; border-radius: var(--enz-shape-card); background: #111; overflow: hidden; }
  .frame:fullscreen { aspect-ratio: auto; border-radius: 0; }
  .screen { position: absolute; inset: 0; }
  .placeholder { position: absolute; inset: 0; display: grid; place-content: center; justify-items: center; gap: var(--enz-space-3); color: #c8c8cc; text-align: center; padding: var(--enz-space-6); }
  .placeholder p { margin: 0; max-width: 40ch; }
  .hint { margin: 0; font-size: var(--enz-text-footnote); color: var(--enz-text-muted); }
</style>
