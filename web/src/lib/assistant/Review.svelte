<script lang="ts">
  import type { AssistantCard } from "../api/generated/AssistantCard";
  import type { Operation } from "../api/generated/Operation";
  import { ApiFailure } from "../api/client";
  import { describe, sentence } from "../errors";
  import { t } from "../i18n";
  import { backupHomes, homeLabel } from "../storage/homes";
  import PlanReview from "../storage/PlanReview.svelte";
  import { Button, Dialog, TextField } from "../ui";
  import Access from "./Access.svelte";
  import { cardTitle, factText, forGood, plainFacts, type AssistantClient } from "./chat";

  let { open = $bindable(false), id, card, client, onallowed }: {
    open?: boolean;
    id: number;
    card: AssistantCard;
    client: AssistantClient;
    onallowed: () => void;
  } = $props();

  let plan = $state.raw<Operation>();
  const facts = $derived(plainFacts(card));
  let password = $state("");
  let wrong = $state("");
  let error = $state("");
  let busy = $state(false);

  $effect(() => {
    if (!open || !card.operation) return;
    client.plan(card.operation).then((found) => (plan = found), (e) => (error = sentence(e)));
  });
  $effect(() => {
    if (!open) password = "";
  });

  async function allow() {
    if (busy || !plan || (card.needsPassword && !password)) return;
    busy = true;
    wrong = error = "";
    try {
      await client.allow(id, password || undefined, card.operation ?? undefined);
      open = false;
      onallowed();
    } catch (e) {
      if (e instanceof ApiFailure && e.code === "wrong-password") wrong = sentence(e);
      else error = sentence(e);
      if (e instanceof ApiFailure && e.code.startsWith("assistant-card")) {
        plan = undefined;
        onallowed();
      }
    } finally {
      password = "";
      busy = false;
    }
  }
</script>

<Dialog bind:open size="lg" title={cardTitle(card)} dismissible={!busy} submitOnEnter>
  <div class="body">
    {#if card.access.length}<Access changes={card.access} />{/if}
    {#if facts.length}
      <dl>
        {#each facts as fact (fact.key)}<dt>{t(`assistant-fact-${fact.key}`)}</dt><dd>{factText(fact)}</dd>{/each}
      </dl>
    {/if}
    {#if plan}
      <svelte:boundary>
        <PlanReview plan={plan.plan} datasetName={(name) => homeLabel($backupHomes, name)} />
        {#snippet failed(e)}<p class="error" role="alert">{describe(e)}</p>{/snippet}
      </svelte:boundary>
      {#if card.needsPassword}
        <TextField label={t("server-password")} type="password" autocomplete="current-password" bind:value={password} error={wrong} />
      {/if}
    {:else if !error}<p role="status">{t("loading")}</p>{/if}
    {#if error}<p class="error" role="alert">{error}</p>{/if}
  </div>
  {#snippet actions()}
    <Button autofocus disabled={busy} onclick={() => (open = false)}>{t("cancel")}</Button>
    <Button variant={forGood(card) ? "destructive" : "primary"} disabled={busy || !plan || (card.needsPassword && !password)} onclick={allow}>{t("assistant-allow")}</Button>
  {/snippet}
</Dialog>

<style>
  .body { display: flex; flex-direction: column; gap: var(--enz-space-6); }
  dl { display: grid; grid-template-columns: auto minmax(0, 1fr); gap: var(--enz-space-2) var(--enz-space-8); margin: 0; }
  dt { color: var(--enz-text-muted); }
  dd { margin: 0; overflow-wrap: anywhere; }
  p { margin: 0; }
  .error { color: var(--enz-error); }
</style>
