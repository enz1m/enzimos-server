<script lang="ts">
  import Button from "../../lib/ui/Button.svelte";
  import Again from "../Again.svelte";
  import Frame from "../Frame.svelte";
  import RecoveryKey from "../RecoveryKey.svelte";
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
    <RecoveryKey value={phase.recoveryKey} about={phase.tpm ? t("done-key-about") : t("done-key-typed")} written={phase.keyWritten} bind:confirmed>
      {#if phase.tpm}
        <p>{t("done-key-later")}</p>
        <label><input type="checkbox" bind:checked={confirmed} />{t("done-key-skip")}</label>
      {:else}
        <p class="strong">{t("done-key-later-no-tpm")}</p>
      {/if}
    </RecoveryKey>
  {/if}
  <section>
    <h2>{t("done-next-title")}</h2>
    <ol>
      <li>{t("done-next-medium")}</li>
      {#if phase.startMenu}<li class="strong">{t("done-next-menu", { disk: phase.startMenu })}</li>{/if}
      {#if phase.secure && phase.fingerprint}
        <li>{t("done-next-secure")} <span class="mono">{phase.fingerprint}</span></li>
      {:else if phase.secure !== false}
        <li>{t("done-next-secure-general")}{#if phase.fingerprint}{" "}{t("done-next-fingerprint")} <span class="mono">{phase.fingerprint}</span>{/if}</li>
      {/if}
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
  h2 { margin: 0; font-size: var(--enz-text-section); font-weight: var(--enz-weight-semibold); }
  p { margin: 0; }
  .strong { font-weight: var(--enz-weight-semibold); }
  ol { display: flex; flex-direction: column; gap: var(--enz-space-5); margin: 0; padding-inline-start: var(--enz-space-9); }
  .mono { font-family: var(--enz-font-mono); font-size: var(--enz-text-monospace); overflow-wrap: anywhere; }
  .address { display: block; }
  .problem { color: var(--enz-error); }
</style>
