<script lang="ts">
  // Shows what a planned change will do, from the plan the root service
  // returned. Every operation's plan uses some of these fields.
  import { bytes } from "../format";
  import { t } from "../i18n";
  import { Icon } from "../ui";

  type PlanDisk = { model: string; serial: string; sizeBytes: number; filesystem?: string };
  let { plan }: { plan: Record<string, unknown> } = $props();
  const disks = $derived((plan.disks as PlanDisk[] | undefined) ?? []);
  const untouched = $derived((plan.untouchedDisks as PlanDisk[] | undefined) ?? []);
  const steps = $derived((plan.stepIds as string[] | undefined) ?? []);
  const commands = $derived((plan.commands as string[][] | undefined) ?? []);
  const layout = $derived(typeof plan.layout === "string" && typeof plan.kind === "string" ? plan.layout : null);
</script>

<div class="review">
  {#if typeof plan.erases === "string"}
    <p class="note warning"><Icon name="triangle-alert" size={16} /><span>{t("plan-erases")}</span></p>
  {/if}
  {#if typeof plan.writes === "string"}
    <p class="note safe"><Icon name="shield" size={16} /><span>{t("plan-writes-nothing")}</span></p>
  {/if}
  {#if typeof plan.keeps === "string"}
    <p class="note safe"><Icon name="shield" size={16} /><span>{t("plan-keeps-files")}</span></p>
  {/if}
  {#if typeof plan.name === "string" && layout}
    <dl><dt>{t("plan-name")}</dt><dd>{plan.name}</dd></dl>
    <dl>
      <dt>{t("plan-layout")}</dt>
      <dd>{t("plan-layout-value", { layout: t(`layout-${layout}`), kind: t(`kind-${plan.kind}`) })}</dd>
    </dl>
  {/if}
  {#if typeof plan.capacityBytes === "number"}
    <dl><dt>{t("plan-capacity")}</dt><dd>{bytes(plan.capacityBytes)}</dd></dl>
  {/if}
  {#if typeof plan.path === "string"}
    <dl><dt>{t("plan-path")}</dt><dd>{plan.path}</dd></dl>
  {/if}
  {#if layout}<p class="hint">{t(`layout-${layout}-hint`)}</p>{/if}
  {#if disks.length}
    <h3>{t("plan-disks", { count: disks.length })}</h3>
    <ul class="disks">
      {#each disks as disk (disk.serial + disk.model)}
        <li>
          <Icon name="hard-drive" size={16} />
          <span>{disk.model || t("disk-unnamed")} · <strong>{disk.serial || "–"}</strong></span>
          <span class="detail">{bytes(disk.sizeBytes)}{disk.filesystem ? ` · ${disk.filesystem}` : ""}</span>
        </li>
      {/each}
    </ul>
  {/if}
  {#if untouched.length}
    <h3>{t("plan-untouched", { count: untouched.length })}</h3>
    <ul class="disks">
      {#each untouched as disk (disk.serial + disk.model)}
        <li>
          <Icon name="lock" size={16} />
          <span>{disk.model || t("disk-unnamed")} · <strong>{disk.serial || "–"}</strong></span>
          <span class="detail">{bytes(disk.sizeBytes)}</span>
        </li>
      {/each}
    </ul>
  {/if}
  {#if steps.length}
    <ol class="steps">{#each steps as step (step)}<li>{t(`plan-step-${step}`)}</li>{/each}</ol>
  {/if}
  {#if commands.length}
    <details>
      <summary>{t("plan-commands")}</summary>
      {#each commands as command, i (i)}<pre>{command.join(" ")}</pre>{/each}
    </details>
  {/if}
</div>

<style>
  .review { display: flex; flex-direction: column; gap: var(--enz-space-5); color: var(--enz-text); }
  .note { margin: 0; display: flex; gap: var(--enz-space-3); align-items: flex-start; padding: var(--enz-space-4) var(--enz-space-5); border-radius: var(--enz-shape-row); }
  .note :global(.icon) { flex: none; margin-top: 2px; }
  .warning { background: var(--enz-warning-soft); color: var(--enz-tone-warning-fg); }
  .safe { background: var(--enz-success-soft); color: var(--enz-tone-success-fg); }
  .hint { margin: 0; font-size: var(--enz-text-label); color: var(--enz-text-muted); }
  dl { margin: 0; display: flex; justify-content: space-between; gap: var(--enz-space-6); }
  dt { color: var(--enz-text-muted); }
  dd { margin: 0; text-align: end; overflow-wrap: anywhere; }
  h3 { margin: 0; font-size: var(--enz-text-footnote); font-weight: var(--enz-weight-semibold); color: var(--enz-text-muted); }
  ul, ol { margin: 0; padding: 0; }
  .disks { list-style: none; display: flex; flex-direction: column; gap: var(--enz-space-3); }
  .disks li { display: grid; grid-template-columns: 20px 1fr; column-gap: var(--enz-space-3); align-items: center; }
  .disks strong { font-weight: var(--enz-weight-semibold); }
  .disks .detail { grid-column: 2; font-size: var(--enz-text-label); color: var(--enz-text-muted); }
  .steps { padding-inline-start: var(--enz-space-8); display: flex; flex-direction: column; gap: var(--enz-space-2); }
  details { font-size: var(--enz-text-label); color: var(--enz-text-muted); }
  summary { cursor: pointer; width: fit-content; padding-inline: var(--enz-space-2); border-radius: var(--enz-shape-row); }
  summary:focus-visible { outline: var(--enz-stroke-focus-ring) solid var(--enz-focus-ring); }
  pre { margin: var(--enz-space-2) 0 0; white-space: pre-wrap; word-break: break-all; font-size: var(--enz-text-label); }
</style>
