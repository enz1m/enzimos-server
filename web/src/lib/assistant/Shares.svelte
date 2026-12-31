<script lang="ts">
  import type { AssistantShare } from "../api/generated/AssistantShare";
  import type { AssistantSharePerson } from "../api/generated/AssistantSharePerson";
  import { t } from "../i18n";

  let { shares, incomplete }: { shares: AssistantShare[]; incomplete: boolean } = $props();
  const id = $props.id();

  function who(people: AssistantSharePerson[], everyone: boolean): string {
    if (!everyone && people.length === 1 && people[0].you && !people[0].filesOnly) return t("assistant-shares-you");
    const names = people.map(({ name, filesOnly }) => (filesOnly ? t("assistant-shares-files", { name }) : name));
    if (everyone) names.unshift(t("assistant-shares-everyone"));
    return names.join(", ") || t("assistant-shares-nobody");
  }
</script>

<section aria-labelledby={id}>
  <h3 {id}>{shares.length ? t("assistant-shares-title", { count: shares.length }) : t("assistant-shares-none")}</h3>
  {#each shares as share (share.folder + share.sharedAs)}
    <div class="share">
      <strong>{share.folder}</strong>
      {#if share.sharedAs}<small>{t("assistant-shares-as", { name: share.sharedAs })}</small>{/if}
      {#if share.state === "open"}
        <dl>
          <div><dt>{t("assistant-shares-open")}</dt><dd>{who(share.open, share.everyoneOpens)}</dd></div>
          <div><dt>{t("assistant-shares-change")}</dt><dd>{who(share.change, share.everyoneChanges)}</dd></div>
        </dl>
        {#if share.waiting.length}<small>{t("assistant-shares-waiting", { names: share.waiting.join(", ") })}</small>{/if}
      {:else}<small>{t(share.state === "unknown" ? "smart-findings-unchecked" : `assistant-shares-${share.state}`)}</small>{/if}
    </div>
  {/each}
  {#if incomplete}<small>{t("assistant-shares-incomplete")}</small>{/if}
</section>

<style>
  section { display: flex; flex-direction: column; gap: var(--enz-space-5); padding: var(--enz-space-6); border: var(--enz-stroke-hairline) solid var(--enz-border); border-radius: var(--enz-shape-card); background: var(--enz-surface); overflow-wrap: anywhere; }
  h3 { margin: 0; font-size: inherit; font-weight: var(--enz-weight-semibold); }
  .share { display: flex; flex-direction: column; gap: var(--enz-space-1); }
  strong { font-weight: var(--enz-weight-semibold); }
  dl { display: grid; gap: var(--enz-space-1); margin: 0; }
  dl div { display: flex; gap: var(--enz-space-4); }
  dt { flex: none; color: var(--enz-text-muted); }
  dd { min-width: 0; margin: 0; }
  small { color: var(--enz-text-muted); }
</style>
