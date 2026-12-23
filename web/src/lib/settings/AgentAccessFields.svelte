<script lang="ts">
  // What an agent may do and until when.
  import type { Snippet } from "svelte";
  import type { AgentAccess } from "../api/generated/AgentAccess";
  import type { AgentLevel } from "../api/generated/AgentLevel";
  import { t } from "../i18n";
  import { Icon, SelectField } from "../ui";

  let {
    access = $bindable(),
    days = $bindable(),
    levels,
    sandboxes,
    ends,
    children,
  }: {
    access: AgentAccess;
    /** The chosen end, "" to keep the current one. */
    days: string;
    /** What this server offers. */
    levels: AgentLevel[];
    sandboxes: boolean;
    /** The current end date, when there is one to keep. */
    ends?: string;
    /** A field beside the end, such as the password. */
    children?: Snippet;
  } = $props();
  const id = $props.id();
  const server = $derived(access.level !== "none");
</script>

{#snippet box(title: string, hint: string, checked: boolean, set: (on: boolean) => void)}
  <label class:selected={checked}>
    <input type="checkbox" bind:checked={() => checked, set} />
    <span class="mark">{#if checked}<Icon name="check" size={12} />{/if}</span>
    <span><b>{title}</b><small>{hint}</small></span>
  </label>
{/snippet}

<div class="access">
  {#if sandboxes}
    {@render box(
      t("agents-sandboxes"),
      access.sandboxes && !server ? t("agents-sandboxes-only") : t("agents-sandboxes-hint"),
      access.sandboxes,
      (on) => (access.sandboxes = on),
    )}
    {@render box(t("agents-server"), t("agents-server-hint"), server, (on) => (access.level = on ? "look" : "none"))}
  {/if}
  {#if server || !sandboxes}
    <div class="levels" class:below={sandboxes} role="radiogroup" aria-label={t("agents-access")}>
      {#each levels as level (level)}
        <label class:selected={access.level === level}>
          <input type="radio" name="{id}-level" value={level} bind:group={access.level} data-autofocus={(!sandboxes && access.level === level) || undefined} />
          <span class="mark"></span>
          <span><b>{t(`agents-level-${level}`)}</b><small>{t(`agents-level-${level}-hint`)}</small></span>
        </label>
      {/each}
    </div>
  {/if}
</div>
<div class="fields">
  <SelectField
    label={t("agents-ends")}
    bind:value={days}
    options={[...(ends ? [{ value: "", label: ends }] : []), ...[7, 30, 90, 365].map((n) => ({ value: String(n), label: t("agents-in-days", { days: n }) }))]}
  />
  {@render children?.()}
</div>

<style>
  .access, .levels { display: grid; gap: var(--enz-space-4); text-align: start; }
  .below { margin-inline-start: var(--enz-space-9); }
  label { position: relative; display: flex; align-items: flex-start; gap: var(--enz-space-5); padding: var(--enz-space-5); border: 1px solid var(--enz-border); border-radius: var(--enz-shape-row); color: var(--enz-text); cursor: pointer; }
  .selected { border-color: var(--enz-accent); background: var(--enz-accent-soft); }
  label:focus-within { outline: var(--enz-stroke-focus-ring) solid var(--enz-focus-ring); }
  input { position: absolute; width: 1px; height: 1px; margin: 0; opacity: 0; }
  .mark { display: grid; flex: none; place-items: center; box-sizing: border-box; width: 16px; height: 16px; margin-top: 1px; border: 1px solid var(--enz-field-border-strong); border-radius: 5px; color: var(--enz-accent-filled-ink); }
  [type="radio"] + .mark { border-radius: 50%; }
  :checked + .mark { border-color: var(--enz-accent-filled); background: var(--enz-accent-filled); }
  [type="radio"]:checked + .mark { border-width: 5px; background: var(--enz-accent-filled-ink); }
  b, small { display: block; }
  b { font-weight: var(--enz-weight-semibold); }
  small { font-size: var(--enz-text-label); color: var(--enz-text-muted); }
  .fields { display: grid; grid-template-columns: repeat(auto-fit, minmax(min(200px, 100%), 1fr)); align-items: start; gap: var(--enz-space-6); text-align: start; }
</style>
