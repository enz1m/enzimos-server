<script lang="ts">
  import Button from "../../lib/ui/Button.svelte";
  import Icon from "../../lib/ui/Icon.svelte";
  import Again from "../Again.svelte";
  import Frame from "../Frame.svelte";
  import { installer, type Phase, type State } from "../installer.svelte";
  import type { Text } from "../texts";

  let { state: now, phase }: { state: State; phase: Extract<Phase, { name: "done" }> } = $props();
  const { t, text } = installer;
  const [name, ...numbers] = $derived(now.addresses);
  let confirmed = $state(false);
  let problem = $state<Text | null>(null);
  const ready = $derived(!phase.encrypted || confirmed || (!now.here && phase.keyWritten));

  async function end(action: "restart" | "off") {
    problem = now.here && phase.encrypted ? await installer.tell("key-written") : null;
    problem ??= await installer.tell("power", { action, withoutKey: !now.here });
  }
</script>

<Frame title={t("done-title")}>
  {#if phase.encrypted}
  <section class="key">
    <h2><Icon name="key-round" size={18} />{t("done-key-title")}</h2>
    {#if phase.recoveryKey}
      <p class="secret">{phase.recoveryKey}</p>
      <p>{phase.tpm ? t("done-key-about") : t("done-key-typed")}</p>
      <label><input type="checkbox" bind:checked={confirmed} />{t("done-key-written")}</label>
    {:else}
      <p>{t("done-key-web")}</p>
      {#if phase.keyWritten}
        <p class="good"><Icon name="circle-check" size={16} />{t("done-key-confirmed")}</p>
      {:else if phase.tpm}
        <p>{t("done-key-later")}</p>
        <label><input type="checkbox" bind:checked={confirmed} />{t("done-key-skip")}</label>
      {:else}
        <p class="strong">{t("done-key-later-no-tpm")}</p>
      {/if}
    {/if}
  </section>
  {/if}
  <section>
    <h2>{t("done-next-title")}</h2>
    <ol>
      <li>{t("done-next-medium")}</li>
      {#if phase.fingerprint}<li>{t("done-next-secure")} <span class="mono">{phase.fingerprint}</span></li>{/if}
      <li>{t("done-next-open")}<strong class="address">{name}</strong>
        {#if numbers.length}{t("done-next-other")}{#each numbers as address (address)}<strong class="address">{address}</strong>{/each}{/if}</li>
      <li>{t("done-next-warning")}</li>
      <li>{t("done-next-code")}</li>
      <li>{t("done-next-update")}</li>
    </ol>
  </section>
  {#if now.here && now.way === "web" && now.sign}<Again sign={now.sign} about={t("screen-page")} />{/if}
  {#if problem}<p class="problem" role="alert">{text(problem)}</p>{/if}
  {#snippet buttons()}
    <Button size="lg" disabled={!ready} onclick={() => end("off")}>{t("done-off")}</Button>
    <Button variant="primary" size="lg" disabled={!ready} onclick={() => end("restart")}>{t("done-restart")}</Button>
  {/snippet}
</Frame>

<style>
  section { display: flex; flex-direction: column; gap: var(--enz-space-5); }
  h2 { display: flex; align-items: center; gap: var(--enz-space-4); margin: 0; font-size: var(--enz-text-section); font-weight: var(--enz-weight-semibold); }
  p { margin: 0; }
  .key { padding: var(--enz-space-8); border-radius: var(--enz-shape-card); background: var(--enz-background); }
  .secret { padding: var(--enz-space-6); border-radius: var(--enz-shape-card); background: var(--enz-surface); font: 600 20px/1.5 var(--enz-font-mono); letter-spacing: 0.02em; text-align: center; overflow-wrap: anywhere; }
  .strong { font-weight: var(--enz-weight-semibold); }
  .good { display: flex; align-items: center; gap: var(--enz-space-3); color: var(--enz-tone-success-fg); }
  label { display: flex; align-items: center; gap: var(--enz-space-5); font-weight: var(--enz-weight-medium); cursor: pointer; }
  input { flex: none; width: 18px; height: 18px; margin: 0; accent-color: var(--enz-accent-filled); }
  ol { display: flex; flex-direction: column; gap: var(--enz-space-5); margin: 0; padding-inline-start: var(--enz-space-9); }
  .mono { font-family: var(--enz-font-mono); font-size: var(--enz-text-monospace); overflow-wrap: anywhere; }
  .address { display: block; }
  .problem { color: var(--enz-error); }
</style>
