<script lang="ts">
  import type { Snippet } from "svelte";
  import logo from "../lib/brand/lockup-horizontal.svg";
  import { installer } from "./installer.svelte";

  // One page of the installer: the logo, a card and its buttons, which stay
  // in sight while a long page scrolls.
  let { title, intro, step, narrow = false, buttons, children }: { title: string; intro?: string; step?: number; narrow?: boolean; buttons?: Snippet; children?: Snippet } = $props();
  const steps = 5;
  const { t, text } = installer;
  // Only for a window that is about the disk, not for one that has just opened.
  const about = $derived(["disk", "protection", "review"].includes(installer.draft?.page ?? ""));
  const notice = $derived(about && installer.state?.phase.name === "choosing" ? installer.state.notice : null);
</script>

<div class="page">
  <img class="logo" src={logo} alt="enzimOS Server" width="167" height="26" />
  <main class="card" class:narrow>
    <header>
      {#if step}
        <div class="steps" role="img" aria-label={t("step-of", { step, all: steps })}>
          {#each { length: steps }, i}<span class:done={i < step}></span>{/each}
        </div>
      {/if}
      <h1>{title}</h1>
      {#if intro}<p>{intro}</p>{/if}
    </header>
    {#if notice}<p class="notice" role="alert">{text(notice)}</p>{/if}
    {@render children?.()}
    {#if buttons}<footer>{@render buttons()}</footer>{/if}
  </main>
  {#if installer.lost && installer.state}<p class="lost" role="status">{t("lost")}</p>{/if}
</div>

<style>
  .page { min-height: 100vh; display: flex; flex-direction: column; align-items: center; justify-content: center; gap: var(--enz-space-9); padding: var(--enz-space-10) var(--enz-space-8); }
  :global(:root[data-here]) .page { min-height: calc(100vh / 1.2); }
  @media (max-width: 1100px), (max-height: 760px) { :global(:root[data-here]) .page { min-height: 100vh; } }
  /* A picture, not the usual mask: WebKit cuts the edge of a mask that lies
     between two pixels, as on the server's own screen. */
  .logo { flex: none; opacity: 0.9; }
  @media (prefers-color-scheme: dark) { .logo { filter: invert(1); } }
  .card {
    width: min(620px, 100%);
    display: flex;
    flex-direction: column;
    gap: var(--enz-space-9);
    padding: var(--enz-space-11) var(--enz-space-11) 0;
    border-radius: var(--enz-shape-dialog);
    background: var(--enz-surface);
    box-shadow: var(--enz-elevation-3);
  }
  .card::after { content: ""; height: var(--enz-space-10); margin-top: calc(-1 * var(--enz-space-9)); flex: none; }
  .card:has(footer)::after { display: none; }
  .narrow { width: min(420px, 100%); }
  header { display: flex; flex-direction: column; gap: var(--enz-space-4); }
  h1 { margin: 0; font-size: var(--enz-text-large-title); font-weight: var(--enz-weight-bold); line-height: 1.2; }
  header p { margin: 0; color: var(--enz-text-muted); }
  .notice { margin: 0; color: var(--enz-error); }
  .steps { display: flex; gap: var(--enz-space-3); margin-bottom: var(--enz-space-4); }
  .steps span { flex: 1; height: 4px; border-radius: 2px; background: var(--enz-meter-track); }
  .steps .done { background: var(--enz-accent-filled); }
  footer {
    position: sticky;
    bottom: 0;
    display: flex;
    justify-content: flex-end;
    flex-wrap: wrap;
    gap: var(--enz-space-4);
    margin-inline: calc(-1 * var(--enz-space-11));
    padding: var(--enz-space-7) var(--enz-space-11) var(--enz-space-9);
    border-radius: 0 0 var(--enz-shape-dialog) var(--enz-shape-dialog);
    background: var(--enz-surface);
  }
  footer :global(button:first-child:not(:last-child)) { margin-inline-end: auto; }
  .lost { position: fixed; top: var(--enz-space-6); margin: 0; padding: var(--enz-space-4) var(--enz-space-7); border-radius: var(--enz-radius-full); background: var(--enz-warning-soft); color: var(--enz-tone-warning-fg); }
  @media (max-width: 560px) {
    .page { justify-content: flex-start; padding: var(--enz-space-8) var(--enz-space-5); gap: var(--enz-space-8); }
    .card { padding: var(--enz-space-9) var(--enz-space-8) 0; }
    footer { margin-inline: calc(-1 * var(--enz-space-8)); padding-inline: var(--enz-space-8); }
  }
</style>
