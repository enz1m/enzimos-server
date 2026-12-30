<script lang="ts">
  import { wholeNumberError } from "../ui/validation";
  import type { VmDetails } from "../api/generated/VmDetails";
  import { dateLocale, t } from "../i18n";
  import ChangeDialog from "../storage/ChangeDialog.svelte";
  import { Button, Row, Section, Switch, TextField } from "../ui";
  import "./vms.css";

  let { details, onchanged, ondeleted }: { details: VmDetails; onchanged: () => void; ondeleted: () => void } = $props();
  const config = $derived(details.config);
  const stopped = $derived(details.state === "stopped" || details.state === "crashed");
  let startOpen = $state(false);
  let start = $state({ enabled: false, order: "10", delay: "0" });
  let describeOpen = $state(false);
  let description = $state("");
  let templateOpen = $state(false);
  let deleteOpen = $state(false);
  let typed = $state("");

  function update(change: (c: typeof config) => void) {
    const c = structuredClone($state.snapshot(config));
    change(c);
    return { operation: "vm-update", params: { name: config.name, config: c } };
  }
  const orderError = $derived(wholeNumberError(Number(start.order), 0, 1000));
  const delayError = $derived(wholeNumberError(Number(start.delay), 0, 600));
  function startRequest() {
    const order = Number(start.order);
    const delay = Number(start.delay);
    if (orderError || delayError) return null;
    return update((c) => (c.autostart = { enabled: start.enabled, order, delaySeconds: delay }));
  }
</script>

<Section title={t("vm-settings-start")}>
  <Row
    icon="power"
    title={config.autostart.enabled ? t("vm-settings-autostart-on") : t("vm-settings-autostart-off")}
    subtitle={config.autostart.enabled ? t("vm-settings-autostart-detail", { order: config.autostart.order, delay: config.autostart.delaySeconds }) : t("vm-settings-autostart-hint")}
  >
    {#snippet trailing()}
      <Button disabled={config.template} onclick={() => { start = { enabled: true, order: String(config.autostart.order), delay: String(config.autostart.delaySeconds) }; startOpen = true; }}>{t("vm-change")}</Button>
    {/snippet}
  </Row>
</Section>

<Section title={t("vm-settings-about")}>
  <Row icon="info" title={config.description || t("vm-settings-no-description")} subtitle={t("vm-settings-created", { when: new Date(config.createdAt * 1000).toLocaleDateString(dateLocale(), { dateStyle: "medium" }) })} detail={`UUID ${config.uuid}`}>
    {#snippet trailing()}<Button onclick={() => { description = config.description; describeOpen = true; }}>{t("vm-change")}</Button>{/snippet}
  </Row>
  <Row icon="layers" title={config.template ? t("vm-settings-is-template") : t("vm-settings-make-template")} subtitle={stopped ? t(config.template ? "vm-settings-is-template-hint" : "vm-settings-make-template-hint") : t("vm-settings-stop-first")}>
    {#snippet trailing()}{#if stopped}<Button onclick={() => (templateOpen = true)}>{config.template ? t("vm-settings-template-undo") : t("vm-settings-template-do")}</Button>{/if}{/snippet}
  </Row>
</Section>

<Section title={t("vm-settings-danger")}>
  <Row icon="trash-2" title={t("vm-settings-delete")} subtitle={stopped ? t("vm-settings-delete-hint") : t("vm-settings-stop-first")}>
    {#snippet trailing()}{#if stopped}<Button variant="destructive" onclick={() => { typed = ""; deleteOpen = true; }}>{t("vm-settings-delete-button")}</Button>{/if}{/snippet}
  </Row>
</Section>

<ChangeDialog icon="power" bind:open={startOpen} title={t("vm-settings-start-title", { name: config.name })} confirm={t("vm-save")} done={t("vm-saved")} request={startRequest} ondone={onchanged}>
  {#snippet form()}
    <div class="vm-form">
      <div class="vm-line"><span>{t("vm-settings-autostart")}<span class="vm-hint">{t("vm-settings-autostart-hint")}</span></span><Switch label={t("vm-settings-autostart")} bind:checked={start.enabled} /></div>
      {#if start.enabled}
        <div class="vm-grid">
          <TextField type="number" label={t("vm-settings-order")} need={orderError} bind:value={start.order} hint={t("vm-settings-order-hint")} />
          <TextField type="number" label={t("vm-settings-delay")} need={delayError} bind:value={start.delay} hint={t("vm-settings-delay-hint")} />
        </div>
      {/if}
    </div>
  {/snippet}
</ChangeDialog>

<ChangeDialog icon="pencil" bind:open={describeOpen} title={t("vm-settings-description-title")} confirm={t("vm-save")} done={t("vm-saved")} request={() => (description.length <= 500 ? update((c) => (c.description = description.trim())) : null)} ondone={onchanged}>
  {#snippet form()}
    <div class="vm-form"><TextField label={t("vm-settings-description")} bind:value={description} /></div>
  {/snippet}
</ChangeDialog>

<ChangeDialog icon="monitor" bind:open={templateOpen} title={config.template ? t("vm-settings-template-undo-title", { name: config.name }) : t("vm-settings-template-do-title", { name: config.name })} confirm={config.template ? t("vm-settings-template-undo") : t("vm-settings-template-do")} done={t("vm-saved")} request={() => update((c) => { c.template = !c.template; c.autostart.enabled = false; })} ondone={onchanged} />

<ChangeDialog icon="trash-2" bind:open={deleteOpen} title={t("vm-settings-delete-title", { name: config.name })} confirm={t("vm-settings-delete-button")} destructive done={t("vm-deleted", { name: config.name })} request={() => (typed === config.name ? { operation: "vm-delete", params: { name: config.name } } : null)} ondone={ondeleted}>
  {#snippet form()}
    <div class="vm-form">
      <p class="vm-hint">{t("vm-settings-delete-hint")}</p>
      <TextField label={t("vm-settings-delete-type", { name: config.name })} bind:value={typed} />
    </div>
  {/snippet}
</ChangeDialog>
