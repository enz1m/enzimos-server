<script lang="ts">
  import { onMount } from "svelte";
  import { api } from "../api/client";
  // Snapshots of everything the VM keeps on its pool, and copies of it:
  // clones and templates.
  import { untrack } from "svelte";
  import type { VmDetails } from "../api/generated/VmDetails";
  import type { VmSnapshot } from "../api/generated/VmSnapshot";
  import { binaryBytes, relativeTime } from "../format";
  import { dateLocale, t } from "../i18n";
  import ChangeDialog from "../storage/ChangeDialog.svelte";
  import { Badge, Button, Row, Section, Switch, TextField } from "../ui";
  import "./vms.css";

  let { details, onchanged, oncloned, cloneRequest = 0 }: {
    details: VmDetails;
    onchanged: () => void;
    oncloned?: (name: string) => void;
    /** Changes when the page asks for a new VM from this template. */
    cloneRequest?: number;
  } = $props();
  const name = $derived(details.config.name);
  const stopped = $derived(details.state === "stopped" || details.state === "crashed");
  const NAME = /^[a-z](?:[a-z0-9-]{0,30}[a-z0-9])?$/;

  let takeOpen = $state(false);
  let label = $state("");
  let chosen = $state<VmSnapshot | null>(null);
  let rollbackOpen = $state(false);
  let deleteOpen = $state(false);
  let cloneOpen = $state(false);
  let newName = $state("");
  let asTemplate = $state(false);
  const sorted = $derived([...details.snapshots].sort((a, b) => b.createdAt - a.createdAt));
  const later = $derived(chosen ? sorted.filter((s) => s.createdAt > chosen!.createdAt).length : 0);
  let timeZone = $state("");
  onMount(() => {
    api.settings().then((cfg) => { if (cfg?.timeZone) timeZone = cfg.timeZone; }).catch(() => {});
  });
  const when = (s: VmSnapshot) =>
    new Date(s.createdAt * 1000).toLocaleString(dateLocale(), {
      dateStyle: "medium",
      timeStyle: "short",
      ...(timeZone ? { timeZone } : {}),
    });

  $effect(() => {
    if (cloneRequest > 0) untrack(() => clone(false));
  });
  function clone(template: boolean) {
    newName = details.config.template ? "" : `${name}-copy`.slice(0, 32);
    asTemplate = template;
    cloneOpen = true;
  }
</script>

<Section title={t("vm-snap-title", { count: sorted.length })} description={t("vm-snap-description")}>
  {#if sorted.length === 0}<Row icon="camera" title={t("vm-snap-none")} />{:else if !stopped}<p class="vm-hint inset">{t("vm-snap-stop-to-roll-back")}</p>{/if}
  {#each sorted as s (s.id)}
    <Row icon="camera" title={s.label || when(s)} subtitle={[s.label ? when(s) : "", t("vm-snap-used", { used: binaryBytes(s.usedBytes) })].filter(Boolean).join(" · ")}>
      {#snippet trailing()}
        <span class="vm-when">{relativeTime(s.createdAt)}</span>
        {#if s.whileRunning}<Badge>{t("vm-snap-while-running")}</Badge>{/if}
        {#if stopped}<Button onclick={() => { chosen = s; rollbackOpen = true; }}>{t("vm-snap-rollback")}</Button>{/if}
        <Button variant="ghost" icon="trash-2" onclick={() => { chosen = s; deleteOpen = true; }}>{t("vm-remove")}</Button>
      {/snippet}
    </Row>
  {/each}
  <div class="vm-footer"><Button variant="ghost" icon="camera" disabled={details.config.template} onclick={() => { label = ""; takeOpen = true; }}>{t("vm-snap-take")}</Button></div>
</Section>

<Section title={t("vm-copies-title")} description={t(details.config.template ? "vm-copies-template-hint" : "vm-copies-hint")}>
  {#if details.config.template}
    <Row icon="copy" title={t("vm-copies-from-template")} subtitle={t("vm-copies-from-template-hint")}>
      {#snippet trailing()}<Button variant="primary" onclick={() => clone(false)}>{t("vm-copies-new-vm")}</Button>{/snippet}
    </Row>
  {:else}
    <Row icon="copy" title={t("vm-copies-clone")} subtitle={t("vm-copies-clone-hint")}>
      {#snippet trailing()}<Button onclick={() => clone(false)}>{t("vm-copies-clone-button")}</Button>{/snippet}
    </Row>
    <Row icon="layers" title={t("vm-copies-template")} subtitle={t("vm-copies-template-row-hint")}>
      {#snippet trailing()}<Button onclick={() => clone(true)}>{t("vm-copies-template-button")}</Button>{/snippet}
    </Row>
  {/if}
  {#if details.clones.length}
    <Row icon="info" title={t("vm-copies-dependents", { vms: details.clones.join(", ") })} subtitle={t("vm-copies-dependents-hint")} />
  {/if}
</Section>

<ChangeDialog
  bind:open={takeOpen}
  icon="camera"
  title={t("vm-snap-take-title", { name })}
  confirm={t("vm-snap-take")}
  done={t("vm-snap-taken", { name })}
  request={() => (label.length <= 64 ? { operation: "vm-snapshot", params: { name, label: label.trim() } } : null)}
  ondone={onchanged}
>
  {#snippet form()}
    <div class="vm-form">
      <TextField label={t("vm-snap-label")} bind:value={label} placeholder={t("vm-snap-label-placeholder")} />
      {#if !stopped}<p class="vm-hint">{t("vm-snap-running-hint")}</p>{/if}
    </div>
  {/snippet}
</ChangeDialog>

<ChangeDialog
  bind:open={rollbackOpen}
  icon="rotate-ccw"
  title={t("vm-snap-rollback-title", { name })}
  confirm={t("vm-snap-rollback")}
  destructive
  done={t("vm-snap-rolled-back", { name })}
  request={() => (chosen ? { operation: "vm-snapshot-rollback", params: { name, snapshot: chosen.id } } : null)}
  ondone={onchanged}
>
  {#snippet form()}
    <div class="vm-form">
      <p class="vm-hint">{t("vm-snap-rollback-hint", { when: chosen ? when(chosen) : "" })}</p>
      {#if later}<p class="vm-note warning">{t("vm-snap-rollback-later", { count: later })}</p>{/if}
    </div>
  {/snippet}
</ChangeDialog>

<ChangeDialog
  icon="trash-2"
  bind:open={deleteOpen}
  title={t("vm-snap-delete-title")}
  confirm={t("vm-remove")}
  destructive
  done={t("vm-snap-deleted")}
  request={() => (chosen ? { operation: "vm-snapshot-delete", params: { name, snapshot: chosen.id } } : null)}
  ondone={onchanged}
/>

<ChangeDialog
  bind:open={cloneOpen}
  icon="copy"
  title={asTemplate ? t("vm-copies-template-title", { name }) : t("vm-copies-clone-title", { name })}
  confirm={asTemplate ? t("vm-copies-template-button") : t("vm-copies-clone-button")}
  done={t("vm-copies-done", { name: newName })}
  request={() => (NAME.test(newName) ? { operation: "vm-clone", params: { name, newName, template: asTemplate } } : null)}
  ondone={() => { onchanged(); oncloned?.(newName); }}
>
  {#snippet form()}
    <div class="vm-form">
      <TextField label={t("vm-name")} bind:value={newName} hint={t("vm-name-hint")} error={newName && !NAME.test(newName) ? t("vm-name-invalid") : undefined} />
      {#if !details.config.template}
        <div class="vm-line"><span>{t("vm-copies-as-template")}<span class="vm-hint">{t("vm-copies-as-template-hint")}</span></span><Switch label={t("vm-copies-as-template")} bind:checked={asTemplate} /></div>
      {/if}
    </div>
  {/snippet}
</ChangeDialog>

<style>
  .inset { padding: var(--enz-space-2) var(--enz-space-5); }
</style>
