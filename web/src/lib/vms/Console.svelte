<script lang="ts">
  // Interactive VM console: graphical VNC (noVNC) and raw serial port (xterm.js).
  // Both obtain a single-use ticket from POST /api/v1/vms/{name}/console and
  // connect over the dashboard's same-origin WebSocket relay.
  import { untrack } from "svelte";
  import { describe } from "../errors";
  import { t } from "../i18n";
  import { Button, Icon, Segmented } from "../ui";
  import { source } from "./source";

  type Rfb = import("@novnc/novnc").default;
  type Transport = "vnc" | "serial";

  let {
    name,
    running,
    onMonitor = false,
    initialTransport = "vnc",
    onconnected,
  }: {
    name: string;
    running: boolean;
    onMonitor?: boolean;
    initialTransport?: Transport;
    onconnected?: (connected: boolean) => void;
  } = $props();

  let transport = $state<Transport>(untrack(() => initialTransport));
  let screen = $state<HTMLDivElement>();
  let serialHost = $state<HTMLDivElement>();
  let frame = $state<HTMLDivElement>();
  let status = $state<"idle" | "connecting" | "connected" | "closed" | "failed">("idle");
  let error = $state("");
  let rfb: Rfb | null = null;
  $effect(() => onconnected?.(status === "connected"));
  $effect(() => () => onconnected?.(false));
  let cleanupSerial: (() => void) | null = null;
  let connectSeq = 0;

  function teardown() {
    connectSeq++;
    rfb?.disconnect();
    rfb = null;
    cleanupSerial?.();
    cleanupSerial = null;
  }

  async function connectVnc(seq: number) {
    if (!screen || !running || onMonitor) return;
    status = "connecting";
    error = "";
    try {
      const { ticket } = await source.consoleTicket(name);
      if (seq !== connectSeq) return;
      const { default: RFB } = await import("@novnc/novnc");
      if (seq !== connectSeq || !screen) return;
      const scheme = location.protocol === "https:" ? "wss" : "ws";
      const url = `${scheme}://${location.host}/api/v1/vms/${encodeURIComponent(name)}/console/ws?ticket=${encodeURIComponent(ticket)}`;
      const client = new RFB(screen, url, { wsProtocols: ["binary"] });
      client.scaleViewport = true;
      client.resizeSession = false;
      client.background = "transparent";
      client.addEventListener("connect", () => {
        if (seq !== connectSeq) return;
        status = "connected";
        client.focus({ preventScroll: true });
      });
      client.addEventListener("disconnect", (e) => {
        if (seq !== connectSeq) return;
        const clean = (e as CustomEvent<{ clean: boolean }>).detail?.clean;
        status = clean ? "closed" : "failed";
        if (!clean) error = t("vm-console-lost");
        if (rfb === client) rfb = null;
      });
      rfb = client;
    } catch (e) {
      if (seq !== connectSeq) return;
      status = "failed";
      error = describe(e);
    }
  }

  async function connectSerial(seq: number) {
    if (!serialHost || !running) return;
    status = "connecting";
    error = "";
    try {
      const { ticket } = await source.consoleTicket(name);
      if (seq !== connectSeq) return;
      const { openTerminal } = await import("../xterm");
      if (seq !== connectSeq || !serialHost) return;

      serialHost.innerHTML = "";
      const shown = openTerminal(serialHost, {
        scrollback: 2000,
        fontSize: 13,
        fontFamily: 'var(--enz-font-mono), ui-monospace, monospace',
        cursorBlink: true,
        theme: { background: "#111114", foreground: "#e6e6eb" },
      });
      const { term } = shown;
      shown.fit();

      const scheme = location.protocol === "https:" ? "wss" : "ws";
      const url = `${scheme}://${location.host}/api/v1/vms/${encodeURIComponent(name)}/console/ws?serial=true&ticket=${encodeURIComponent(ticket)}`;
      const ws = new WebSocket(url, ["binary"]);
      ws.binaryType = "arraybuffer";
      const encoder = new TextEncoder();

      ws.addEventListener("open", () => {
        if (seq !== connectSeq) {
          ws.close();
          return;
        }
        status = "connected";
        term.focus();
      });
      ws.addEventListener("message", (e) => {
        if (seq !== connectSeq) return;
        if (e.data instanceof ArrayBuffer) {
          term.write(new Uint8Array(e.data));
        } else if (typeof e.data === "string") {
          term.write(e.data);
        }
      });
      ws.addEventListener("close", (e) => {
        if (seq !== connectSeq) return;
        status = e.wasClean ? "closed" : "failed";
        if (!e.wasClean) error = t("vm-console-serial-lost");
      });
      ws.addEventListener("error", () => {
        if (seq !== connectSeq) return;
        status = "failed";
        error = t("vm-console-serial-lost");
      });

      const onData = term.onData((data) => {
        if (ws.readyState !== WebSocket.OPEN) return;
        const bytes = encoder.encode(data);
        // Server accepts binary messages up to 64 KiB.
        const maxChunk = 32 * 1024;
        for (let off = 0; off < bytes.length; off += maxChunk) {
          ws.send(bytes.subarray(off, off + maxChunk));
        }
      });

      cleanupSerial = () => {
        onData.dispose();
        if (ws.readyState === WebSocket.OPEN || ws.readyState === WebSocket.CONNECTING) ws.close();
        shown.dispose();
      };
    } catch (e) {
      if (seq !== connectSeq) return;
      status = "failed";
      error = describe(e);
    }
  }

  function connect() {
    teardown();
    const seq = connectSeq;
    if (!running) {
      status = "idle";
      return;
    }
    if (transport === "serial") void connectSerial(seq);
    else void connectVnc(seq);
  }

  function fullscreen() {
    if (document.fullscreenElement) document.exitFullscreen();
    else frame?.requestFullscreen?.();
  }

  $effect(() => {
    void transport;
    void running;
    void name;
    untrack(connect);
    return teardown;
  });
</script>

<div class="console">
  <div class="bar">
    <div class="left-controls">
      <Segmented
        label={t("vm-console-transport")}
        bind:value={transport}
        options={[
          { value: "vnc", label: t("vm-console-vnc") },
          { value: "serial", label: t("vm-console-serial") },
        ]}
      />
      <span class="status">
        <span class="dot {status}"></span>
        {t(`vm-console-${running ? status : "off"}`)}
      </span>
    </div>
    <div class="buttons">
      {#if transport === "vnc"}
        <Button icon="key-round" disabled={status !== "connected"} onclick={() => rfb?.sendCtrlAltDel()}>
          {t("vm-console-cad")}
        </Button>
      {/if}
      <Button icon="maximize" disabled={status !== "connected"} onclick={fullscreen}>
        {t("vm-console-fullscreen")}
      </Button>
      {#if running && (status === "closed" || status === "failed")}
        <Button icon="refresh-cw" onclick={connect}>{t("vm-console-reconnect")}</Button>
      {/if}
    </div>
  </div>
  <div class="frame" class:serial={transport === "serial"} bind:this={frame}>
    {#if transport === "vnc"}
      <div class="screen" bind:this={screen}></div>
    {:else}
      <div class="serial-host" bind:this={serialHost}></div>
    {/if}
    {#if !running}
      <div class="placeholder"><Icon name="power" size={28} /><p>{t("vm-console-stopped")}</p></div>
    {:else if onMonitor && transport === "vnc"}
      <div class="placeholder"><Icon name="monitor" size={28} /><p>{t("vm-console-on-monitor")}</p></div>
    {:else if status !== "connected"}
      <div class="placeholder">
        {#if status === "connecting"}<p>{t("vm-console-connecting")}</p>{:else if error}<p>{error}</p>{/if}
      </div>
    {/if}
  </div>
  <p class="hint">{transport === "serial" ? t("vm-console-serial-hint") : t("vm-console-hint")}</p>
</div>

<style>
  .console { display: flex; flex-direction: column; gap: var(--enz-space-4); }
  .bar { display: flex; flex-wrap: wrap; justify-content: space-between; align-items: center; gap: var(--enz-space-4); }
  .left-controls { display: flex; flex-wrap: wrap; align-items: center; gap: var(--enz-space-5); }
  .buttons { display: flex; flex-wrap: wrap; gap: var(--enz-space-3); }
  .status { display: flex; align-items: center; gap: var(--enz-space-3); color: var(--enz-text-muted); font-size: var(--enz-text-label); }
  .dot { width: 8px; height: 8px; border-radius: 50%; background: var(--enz-text-subtle); }
  .dot.connected { background: var(--enz-success); }
  .dot.connecting { background: var(--enz-warning); }
  .dot.failed { background: var(--enz-error); }
  .frame { position: relative; aspect-ratio: 16 / 10; width: 100%; border-radius: var(--enz-shape-card); background: #111114; overflow: hidden; }
  .frame.serial { padding: 10px; }
  .frame:fullscreen { aspect-ratio: auto; border-radius: 0; }
  .screen { position: absolute; inset: 0; }
  .serial-host { position: relative; width: 100%; height: 100%; }
  .placeholder { position: absolute; inset: 0; display: grid; place-content: center; justify-items: center; gap: var(--enz-space-3); color: #c8c8cc; text-align: center; padding: var(--enz-space-6); background: rgb(17 17 20 / 0.85); }
  .placeholder p { margin: 0; max-width: 44ch; }
  .hint { margin: 0; font-size: var(--enz-text-footnote); color: var(--enz-text-muted); }
</style>
