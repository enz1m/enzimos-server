<script lang="ts">
  // What an agent may do and until when.
  import type { AgentAccess } from "../api/generated/AgentAccess";
  import type { AgentLevel } from "../api/generated/AgentLevel";
  import { t } from "../i18n";
  import { Select, Switch } from "../ui";

  let {
    access = $bindable(),
    days = $bindable(),
    levels,
    sandboxes,
    ends,
  }: {
    access: AgentAccess;
    /** The chosen end, "" to keep the current one. */
    days: string;
    /** What this server offers. */
    levels: AgentLevel[];
    sandboxes: boolean;
    /** The current end date, when there is one to keep. */
    ends?: string;
  } = $props();
  const id = $props.id();
  // Without the server itself, an agent can only have sandboxes.
  const choices = $derived<AgentLevel[]>(sandboxes ? ["none", ...levels] : levels);
</script>

<div class="access">
  <div class="levels" role="radiogroup" aria-label={t("agents-access")}>
    {#each choices as level (level)}
      <label class:selected={access.level === level}>
        <input type="radio" name="{id}-level" value={level} bind:group={access.level} data-autofocus={access.level === level || undefined} />
        <span><b>{t(`agents-level-${level}`)}</b><small>{t(`agents-level-${level}-hint`)}</small></span>
      </label>
    {/each}
  </div>
  {#if sandboxes}
    <div class="line">
      <span><b>{t("agents-sandboxes")}</b><small>{t("agents-sandboxes-hint")}</small></span>
      <Switch size="row" label={t("agents-sandboxes")} bind:checked={access.sandboxes} />
    </div>
  {/if}
  <div class="line">
    <span>{t("agents-ends")}</span>
    <Select
      label={t("agents-ends")}
      bind:value={days}
      options={[...(ends ? [{ value: "", label: ends }] : []), ...[7, 30, 90, 365].map((n) => ({ value: String(n), label: t("agents-in-days", { days: n }) }))]}
    />
  </div>
</div>

<style>
  .access, .levels { display: grid; gap: var(--enz-space-4); text-align: start; }
  .levels label { display: flex; align-items: flex-start; gap: var(--enz-space-5); padding: var(--enz-space-5); border: 1px solid var(--enz-border); border-radius: var(--enz-shape-row); color: var(--enz-text); cursor: pointer; }
  .levels .selected { border-color: var(--enz-accent); background: var(--enz-accent-soft); }
  .levels label:focus-within { outline: var(--enz-stroke-focus-ring) solid var(--enz-focus-ring); }
  .levels input { flex: none; width: 16px; height: 16px; margin: 1px 0 0; accent-color: var(--enz-accent-filled); outline: none; }
  b, small { display: block; }
  b { font-weight: var(--enz-weight-semibold); }
  small { font-size: var(--enz-text-label); color: var(--enz-text-muted); }
  .line { display: flex; align-items: center; justify-content: space-between; gap: var(--enz-space-5); color: var(--enz-text); }
</style>
