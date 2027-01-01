<script lang="ts">
  import Button from "../../lib/ui/Button.svelte";
  import Icon from "../../lib/ui/Icon.svelte";
  import Again from "../Again.svelte";
  import Frame from "../Frame.svelte";
  import RecoveryKey from "../RecoveryKey.svelte";
  import { installer, type Phase, type State } from "../installer.svelte";
  import type { Text } from "../texts";

  let { state: now, phase }: { state: State; phase: Extract<Phase, { name: "failed" }> } = $props();
  const { t, text } = installer;
  let log = $state<string | null>(null);
  let confirmed = $state(false);
  let problem = $state<Text | null>(null);

  async function off() {
    problem = now.here && phase.encrypted ? await installer.tell("key-written") : null;
    problem ??= await installer.tell("power", { action: "off" });
  }

  async function show() {
    if (log !== null) {
      log = null;
      return;
    }
    const answer = await fetch("/api/log");
    log = answer.ok ? (await answer.text()).trim().split("\n").slice(-200).join("\n") : null;
  }
  function bottom(element: HTMLElement) {
    element.scrollTop = element.scrollHeight;
  }
</script>

<Frame title={t("failed-title")}>
  <div class="what">
    <Icon name="triangle-alert" size={20} />
    <div>
      <p class="strong">{t("failed-at", { step: t(`step-${phase.step}`) })}</p>
      <p>{phase.text ? text(phase.text) : phase.changed ? t("failed-changed") : t("failed-unchanged")}</p>
      {#if phase.detail}<p class="detail" lang="en">{phase.detail}</p>{/if}
    </div>
  </div>
  {#if phase.encrypted}<RecoveryKey value={phase.recoveryKey} about={t("failed-key")} written={phase.keyWritten} bind:confirmed />{/if}
  <p>{t("failed-advice")}</p>
  <div class="log">
    <button type="button" class="link" onclick={show}>{log === null ? t("failed-log") : t("failed-log-hide")}</button>
    {#if !now.here}<a class="link" href="/api/log" download="enzimos-server-installer.log">{t("failed-log-save")}</a>{/if}
    {#if now.here && now.way !== "web"}<button type="button" class="link" onclick={() => installer.tell("way", { way: "web" })}>{t("failed-log-web")}</button>{/if}
  </div>
  {#if log !== null}<pre use:bottom lang="en">{log}</pre>{/if}
  {#if now.here && now.way === "web" && now.sign}
    <Again sign={now.sign} about={t("screen-log-ready")} />
  {/if}
  {#if problem}<p class="problem" role="alert">{text(problem)}</p>{/if}
  {#snippet buttons()}
    <Button size="lg" disabled={now.here && phase.encrypted && !confirmed} onclick={off}>{t("done-off")}</Button>
    <Button variant="primary" size="lg" onclick={() => installer.tell("again")}>{t("failed-again")}</Button>
  {/snippet}
</Frame>

<style>
  p { margin: 0; }
  .what { display: flex; gap: var(--enz-space-6); padding: var(--enz-space-8); border-radius: var(--enz-shape-card); background: var(--enz-danger-soft); }
  .what > :global(.icon) { color: var(--enz-danger); }
  .what div { display: flex; flex-direction: column; gap: var(--enz-space-3); min-width: 0; }
  .problem { color: var(--enz-error); }
  .strong { font-weight: var(--enz-weight-semibold); }
  .detail, pre { font-family: var(--enz-font-mono); font-size: var(--enz-text-monospace); overflow-wrap: anywhere; }
  .log { display: flex; flex-wrap: wrap; gap: var(--enz-space-4) var(--enz-space-9); }
  .link { padding: 0; border: 0; background: none; color: var(--enz-accent); font: inherit; text-decoration: none; cursor: pointer; }
  pre { max-height: 220px; margin: 0; padding: var(--enz-space-6); overflow: auto; border-radius: var(--enz-shape-card); background: var(--enz-background); white-space: pre-wrap; }
</style>
