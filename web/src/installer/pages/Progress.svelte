<script lang="ts">
  import Button from "../../lib/ui/Button.svelte";
  import Icon from "../../lib/ui/Icon.svelte";
  import Again from "../Again.svelte";
  import Frame from "../Frame.svelte";
  import { installer, type Phase, type State } from "../installer.svelte";

  let { state, phase }: { state: State; phase: Extract<Phase, { name: "countdown" | "installing" }> } = $props();
  const { t } = installer;
  const at = $derived(phase.name === "installing" ? state.steps.indexOf(phase.step) : -1);
  const percent = $derived(phase.name === "installing" ? phase.percent : 0);
</script>

{#if phase.name === "countdown" && phase.from}
  <Frame title={t("countdown-title", { seconds: phase.seconds })} intro={state.here ? t("countdown-screen", { who: phase.from }) : t("countdown-web")}>
    {#snippet buttons()}<Button size="lg" onclick={() => installer.tell("stop")}>{t("stop")}</Button>{/snippet}
  </Frame>
{:else}
  <Frame title={t("progress-title")} intro={t("progress-intro")}>
    <div class="bar" role="progressbar" aria-valuenow={percent} aria-valuemin="0" aria-valuemax="100" aria-label={t("progress-title")}>
      <span class="track"><span class="full" style:width="{percent}%"></span></span>
      <span class="percent">{t("progress-percent", { percent })}</span>
    </div>
    <ol>
      {#each state.steps as step, i (step)}
        <li class:done={i < at} class:now={i === at} aria-current={i === at ? "step" : undefined}>
          <span class="mark">{#if i < at}<Icon name="check" size={16} />{:else if i === at}<span class="turn"></span>{/if}</span>
          {t(`step-${step}`)}
        </li>
      {/each}
    </ol>
    {#if !state.here}
      <p>{t("progress-web")}</p>
    {:else if state.way === "web" && state.sign}
      <Again sign={state.sign} about={t("screen-page")} />
    {/if}
  </Frame>
{/if}

<style>
  .bar { display: flex; align-items: center; gap: var(--enz-space-6); }
  .track { flex: 1; height: 8px; border-radius: 4px; background: var(--enz-meter-track); overflow: hidden; }
  .full { display: block; height: 100%; border-radius: 4px; background: var(--enz-accent-filled); transition: width var(--enz-motion-slow) ease; }
  .percent { min-width: 44px; text-align: end; font-variant-numeric: tabular-nums; font-weight: var(--enz-weight-semibold); }
  ol { display: flex; flex-direction: column; gap: var(--enz-space-5); margin: 0; padding: 0; list-style: none; }
  li { display: flex; align-items: center; gap: var(--enz-space-5); color: var(--enz-text-subtle); }
  .done { color: var(--enz-text-muted); }
  .now { color: var(--enz-text); font-weight: var(--enz-weight-semibold); }
  .mark { display: grid; place-items: center; width: 18px; height: 18px; color: var(--enz-tone-success-fg); }
  .turn { width: 14px; height: 14px; border: 2px solid var(--enz-accent); border-top-color: transparent; border-radius: 50%; animation: turn 1s linear infinite; }
  @keyframes turn { to { transform: rotate(1turn); } }
  p { margin: 0; color: var(--enz-text-muted); }
</style>
