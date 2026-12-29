<script lang="ts">
  import { t } from "../i18n";
  import { Icon } from "../ui";

  let { plan, datasetName = (s) => s }: { datasetName?: (s: string) => string; plan: Record<string, unknown> } = $props();
  const display = (s: string) => s.replace(/\bsmart-[a-f0-9]{24}\b/gi, datasetName);
  const strings = (key: string) => (Array.isArray(plan[key]) ? (plan[key] as unknown[]).filter((s): s is string => typeof s === "string") : []);
  const vm = $derived(plan.vm as { name?: string; action?: string } | undefined);
  const changes = $derived(strings("changes"));
  const warnings = $derived(strings("warnings"));
  const erases = $derived(typeof plan.erases === "string" ? [plan.erases] : strings("erases"));
</script>

<div class="vm-plan">
  {#if vm?.name}
    <dl><dt>{t("vm-plan-vm")}</dt><dd>{vm.name}</dd></dl>
  {/if}
  {#if changes.length}
    <ul class="changes">{#each changes as change, i (i)}<li>{display(change)}</li>{/each}</ul>
  {/if}
  {#each erases as erase, i (i)}
    <p class="note error"><Icon name="triangle-alert" size={16} /><span>{display(erase)}</span></p>
  {/each}
  {#each warnings as warning, i (i)}
    <p class="note warning"><Icon name="info" size={16} /><span>{display(warning)}</span></p>
  {/each}
</div>

<style>
  .vm-plan { display: flex; flex-direction: column; gap: var(--enz-space-4); }
  dl { margin: 0; display: flex; justify-content: space-between; gap: var(--enz-space-6); }
  dt { color: var(--enz-text-muted); }
  dd { margin: 0; text-align: end; }
  .changes { margin: 0; padding-inline-start: var(--enz-space-8); display: flex; flex-direction: column; gap: var(--enz-space-2); }
  .note { margin: 0; display: flex; gap: var(--enz-space-3); align-items: flex-start; padding: var(--enz-space-4) var(--enz-space-5); border-radius: var(--enz-shape-row); }
  .note :global(.icon) { flex: none; margin-top: 2px; }
  .warning { background: var(--enz-warning-soft); color: var(--enz-tone-warning-fg); }
  .error { background: var(--enz-danger-soft); color: var(--enz-tone-error-fg); }
</style>
