<script lang="ts">
  import Button from "../../lib/ui/Button.svelte";
  import Frame from "../Frame.svelte";
  import { installer, type Sign } from "../installer.svelte";

  // What the server's own screen shows while another computer installs.
  let { sign }: { sign: Sign } = $props();
  const { t } = installer;
  const address = $derived(sign.addresses[0]);
</script>

{#snippet code()}
  {#if sign.wait}
    <p class="problem">{t("screen-locked", { seconds: sign.wait })}</p>
  {:else}
    <p class="code">{sign.code.slice(0, 3)} {sign.code.slice(3)}</p>
  {/if}
{/snippet}

<Frame title={t("screen-title")}>
  {#if sign.guest}
    <div class="guest">
      <p class="who">{t("screen-connected", { who: sign.guest })}</p>
      <p>{t("screen-connected-about")}</p>
    </div>
    <div><p>{t("screen-again")}</p>{@render code()}</div>
  {:else if address}
    <div class="open">
      <div class="steps">
        <div>
          <p>{t("screen-open")}</p>
          {#each sign.addresses as each (each)}<p class="address">{each}</p>{/each}
        </div>
        <div><p>{t("screen-code")}</p>{@render code()}</div>
      </div>
      {#if sign.qr}
        <svg class="qr" viewBox="-3 -3 {sign.qr.side + 6} {sign.qr.side + 6}" role="img" aria-label={address} shape-rendering="crispEdges">
          <rect x="-3" y="-3" width="100%" height="100%" fill="#fff" /><path d={sign.qr.path} fill="#000" />
        </svg>
      {/if}
    </div>
    <div class="warning"><p>{t("screen-warning")}</p><p class="mono">{sign.fingerprint}</p></div>
  {:else}
    <p class="problem">{sign.public ? t("screen-public") : t("screen-no-network")}</p>
  {/if}
  {#snippet buttons()}
    <Button size="lg" onclick={() => installer.tell("way", { way: "screen" })}>{t("screen-here")}</Button>
    {#if sign.guest}<Button size="lg" onclick={() => installer.tell("disconnect")}>{t("screen-disconnect")}</Button>{/if}
  {/snippet}
</Frame>

<style>
  p { margin: 0; }
  .open { display: flex; align-items: center; gap: var(--enz-space-10); }
  .steps { flex: 1; display: flex; flex-direction: column; gap: var(--enz-space-9); min-width: 0; }
  .address { font-size: var(--enz-text-large-title); font-weight: var(--enz-weight-semibold); overflow-wrap: anywhere; }
  .code { font-size: 48px; font-weight: var(--enz-weight-bold); font-variant-numeric: tabular-nums; letter-spacing: 0.06em; line-height: 1.2; }
  .qr { flex: none; width: 168px; height: 168px; border-radius: var(--enz-shape-card); }
  .guest, .warning { display: flex; flex-direction: column; gap: var(--enz-space-3); padding: var(--enz-space-8); border-radius: var(--enz-shape-card); }
  .guest { background: var(--enz-success-soft); }
  .warning { background: var(--enz-background); }
  .who { font-size: var(--enz-text-title3); font-weight: var(--enz-weight-semibold); }
  .mono { font-family: var(--enz-font-mono); font-size: var(--enz-text-title); font-weight: var(--enz-weight-semibold); }
  .problem { color: var(--enz-error); font-size: var(--enz-text-title3); }
  @media (max-width: 560px) { .open { flex-direction: column; align-items: stretch; } }
</style>
