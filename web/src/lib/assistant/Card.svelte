<script lang="ts">
  import type { AssistantCard } from "../api/generated/AssistantCard";
  import { describeOperationError } from "../errors";
  import { t } from "../i18n";
  import { Button, Icon } from "../ui";
  import { cardIcon, cardTitle, factText } from "./chat";

  let { card, now, busy = false, onallow, onreview, ondecline }: {
    card: AssistantCard;
    /** Unix seconds. */
    now: number;
    busy?: boolean;
    onallow: () => void;
    onreview: () => void;
    ondecline: () => void;
  } = $props();
  const state = $derived(card.state === "waiting" && now >= card.expires ? "expired" : card.state);
  const good = $derived(state === "done" || state === "started");
  const bad = $derived(state === "failed" || state === "refused" || state === "unknown");
</script>

<section class="card" class:waiting={state === "waiting"} aria-label={cardTitle(card)}>
  <div class="what">
    <span class="icon" class:good class:bad>
      <Icon name={good ? "circle-check" : bad ? "triangle-alert" : cardIcon(card.action)} />
    </span>
    <div class="words">
      <strong>{cardTitle(card)}</strong>
      {#if card.facts.length}
        <dl>
          {#each card.facts as fact (fact.key)}
            <div><dt>{t(`assistant-fact-${fact.key}`)}</dt><dd>{factText(fact)}</dd></div>
          {/each}
        </dl>
      {/if}
      {#if state !== "waiting"}
        <p class="state" class:bad role="status">{t(`assistant-state-${state}`)}</p>
        {#if card.error && bad}<p class="state">{describeOperationError(card.error)}</p>{/if}
      {:else if card.needsPassword}
        <p class="state">{t("assistant-needs-password")}</p>
      {/if}
    </div>
  </div>
  {#if state === "waiting"}
    <div class="buttons">
      <Button disabled={busy} onclick={ondecline}>{t("assistant-decline")}</Button>
      {#if card.review}<Button variant="primary" disabled={busy} onclick={onreview}>{t("assistant-review")}</Button>
      {:else}<Button variant="primary" disabled={busy} onclick={onallow}>{t("assistant-allow")}</Button>{/if}
    </div>
  {/if}
</section>

<style>
  .card { display: flex; flex-direction: column; gap: var(--enz-space-6); padding: var(--enz-space-6); border: var(--enz-stroke-hairline) solid var(--enz-border); border-radius: var(--enz-shape-card); background: var(--enz-surface); }
  .waiting { border-color: var(--enz-border-strong); }
  .what { display: flex; gap: var(--enz-space-5); }
  .icon { padding-top: 1px; color: var(--enz-text-muted); }
  .icon.good { color: var(--enz-success); }
  .icon.bad { color: var(--enz-warning); }
  .words { display: flex; flex: 1; flex-direction: column; gap: var(--enz-space-3); min-width: 0; overflow-wrap: anywhere; }
  strong { font-weight: var(--enz-weight-semibold); }
  dl { display: grid; gap: var(--enz-space-1); margin: 0; }
  dl div { display: flex; gap: var(--enz-space-4); }
  dt { flex: none; color: var(--enz-text-muted); }
  dd { min-width: 0; margin: 0; }
  .state { margin: 0; color: var(--enz-text-muted); }
  .buttons { display: flex; justify-content: flex-end; gap: var(--enz-space-4); flex-wrap: wrap; }
</style>
