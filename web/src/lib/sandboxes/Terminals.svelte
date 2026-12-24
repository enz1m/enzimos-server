<script lang="ts">
  // The dashboard's own frame stays around what a sandbox draws, also in full
  // screen, so that nothing in it can pass for a question of the dashboard.
  import { t } from "../i18n";
  import { Button, IconButton } from "../ui";
  import TerminalView, { type Status } from "./TerminalView.svelte";

  let { id, name }: { id: string; name: string } = $props();
  const MOST = 4;
  let open = $state<{ n: number; status: Status }[]>([]);
  let shown = $state(0);
  let full = $state(false);
  let frame = $state<HTMLDivElement>();
  const now = $derived(open.find((o) => o.n === shown));

  function add() {
    const n = [1, 2, 3, 4].find((n) => !open.some((o) => o.n === n));
    if (!n) return;
    open.push({ n, status: "connecting" });
    shown = n;
  }
  function close(n: number) {
    open = open.filter((o) => o.n !== n);
    if (shown === n) shown = open.at(-1)?.n ?? 0;
    if (!open.length && full) void document.exitFullscreen();
  }
  const fullscreen = () => void (full ? document.exitFullscreen() : frame?.requestFullscreen());
</script>

<svelte:document onfullscreenchange={() => (full = document.fullscreenElement === frame)} />

<div class="frame" class:full bind:this={frame}>
  {#if open.length}
    <div class="bar">
      {#if full}<b>{name}</b><span class="muted">{t("sandbox-terminal-of")}</span>{/if}
      <div class="tabs" role="tablist" aria-label={t("sandbox-terminal")}>
        {#each open as o (o.n)}
          <span class="tab" class:shown={o.n === shown}>
            <button type="button" role="tab" aria-selected={o.n === shown} onclick={() => (shown = o.n)}>{t("sandbox-terminal-number", { n: o.n })}</button>
            <IconButton icon="x" label={t("sandbox-terminal-close", { n: o.n })} onclick={() => close(o.n)} />
          </span>
        {/each}
        {#if open.length < MOST}<IconButton icon="plus" label={t("sandbox-terminal-more")} onclick={add} />{/if}
      </div>
      {#if now}<span class="muted state"><span class="dot {now.status}"></span>{t(`vm-console-${now.status}`)}</span>{/if}
      <Button onclick={fullscreen}>{t(full ? "sandbox-terminal-leave" : "vm-console-fullscreen")}</Button>
    </div>
  {/if}
  <div class="screen">
    {#each open as o (o.n)}<TerminalView {id} shown={o.n === shown} bind:status={o.status} />{/each}
    {#if !open.length}<div class="start"><Button onclick={add}>{t("sandbox-terminal-open")}</Button></div>{/if}
  </div>
</div>

<style>
  .frame { display: flex; flex-direction: column; background: var(--enz-surface); }
  .bar { display: flex; flex-wrap: wrap; align-items: center; gap: 6px 12px; padding-bottom: 10px; }
  .tabs { display: flex; flex: 1; flex-wrap: wrap; align-items: center; gap: 4px; }
  .tab { display: inline-flex; align-items: center; border-radius: var(--enz-shape-field); }
  .tab.shown { background: var(--enz-surface-selected); }
  .tab button[role="tab"] { padding: 6px 0 6px 12px; border: 0; background: none; color: var(--enz-text-muted); font: inherit; cursor: pointer; }
  .tab.shown button[role="tab"] { color: var(--enz-text); }
  .muted { color: var(--enz-text-muted); }
  .state { display: inline-flex; align-items: center; gap: 8px; font-size: var(--enz-text-label); }
  .dot { width: 8px; height: 8px; border-radius: 50%; background: var(--enz-text-subtle); }
  .dot.connected { background: var(--enz-success); }
  .dot.connecting { background: var(--enz-warning); }
  .dot.failed { background: var(--enz-error); }
  .screen { position: relative; height: clamp(260px, 44vh, 460px); overflow: hidden; border-radius: 8px; background: #111114; }
  .start { position: absolute; inset: 0; display: grid; place-content: center; }
  @media (max-width: 720px) { .tabs { flex-basis: 100%; } .state { flex: 1; } }
  .full .bar { padding: 8px 16px; }
  .full .screen { flex: 1; height: auto; border-radius: 0; }
</style>
