<script lang="ts">
  import { onMount } from "svelte";
  import { api, type BurnIn, type SmartDetails } from "../../lib/api/client";
  import type { StorageOverview } from "../../lib/api/generated/StorageOverview";
  import ChangeDialog from "../../lib/storage/ChangeDialog.svelte";
  import DiskDetails from "../../lib/storage/DiskDetails.svelte";
  import { bytes } from "../../lib/format";
  import { t } from "../../lib/i18n";
  import { roleLabel, roleNote, transportName } from "../../lib/storage/roles";
  import { Badge, Button, Row, Section } from "../../lib/ui";

  let {
    storage,
    onchanged = () => {},
    loadBurnIns = api.burnIns,
    loadSmart = api.smart,
    open: initiallyOpen,
  }: {
    storage: StorageOverview;
    onchanged?: () => void;
    loadBurnIns?: () => Promise<BurnIn[]>;
    loadSmart?: (id: string) => Promise<SmartDetails>;
    /** Opens this disk's details at once (screenshots). */
    open?: string;
  } = $props();
  // The newest burn-in of each disk, refreshed while any runs.
  let burnIns = $state<BurnIn[]>([]);
  async function refreshBurnIns() {
    burnIns = await loadBurnIns().catch(() => []);
  }
  onMount(() => {
    refreshBurnIns();
    const timer = setInterval(() => burnIns.some((b) => !b.finished) && refreshBurnIns(), 10_000);
    return () => clearInterval(timer);
  });
  const burnInOf = (id: string) => burnIns.find((b) => b.disk === id);
  let chosen = $state<Entry | null>(null);
  let detailsOpen = $state(false);
  function show(d: Entry) {
    chosen = d;
    detailsOpen = true;
  }
  $effect(() => {
    const d = storage.disks.find((x) => x.disk.id === initiallyOpen);
    if (d) show(d);
  });
  type Entry = StorageOverview["disks"][number];
  const ours = (d: Entry) => d.role.kind === "system" || d.role.kind === "pool";
  const unused = $derived(storage.disks.filter((d) => d.role.kind === "empty"));
  const inUse = $derived(storage.disks.filter(ours));
  const foreign = $derived(storage.disks.filter((d) => d.role.kind !== "empty" && !ours(d)));
  // Disks a pool let go of that couldn't be cleared yet.
  const cleanups = $derived(storage.cleanups ?? []);
  const diskName = (id: string, byId: string) => {
    const d = storage.disks.find((x) => x.disk.id === id);
    return d ? d.disk.model || d.disk.name : byId.split("/").pop() ?? byId;
  };
  let retrying = $state<{ disk: string; name: string } | null>(null);
  let retryOpen = $state(false);
  const healthTone = { good: "success", attention: "warning", failing: "error", unknown: "neutral" } as const;
</script>


{#snippet disk(d: Entry, showRole: boolean)}
  {@const role = roleLabel(d.role)}
  {@const note = roleNote(d.role)}
  {@const burn = burnInOf(d.disk.id)}
  <Row
    icon="hard-drive"
    onclick={() => show(d)}
    title={d.disk.model || d.disk.name}
    subtitle={[t("disk-line", { device: d.disk.name, size: bytes(d.disk.sizeBytes), transport: transportName(d.disk.transport) }), d.disk.serial, note, ...d.disk.healthNotes.filter(() => d.disk.health !== "unknown")]
      .filter(Boolean)
      .join(" · ")}
  >
    {#snippet trailing()}
      {#if burn && !burn.finished}<Badge tone="accent">{t("burn-in-badge-running", { percent: burn.percent })}</Badge>{:else if burn?.result === "failed"}<Badge tone="error">{t("burn-in-badge-failed")}</Badge>{:else if burn?.result === "passed"}<Badge tone="success">{t("burn-in-badge-passed")}</Badge>{:else if burn?.result === "incomplete"}<Badge tone="warning">{t("burn-in-badge-incomplete")}</Badge>{/if}
      {#if showRole}<Badge>{role.label}</Badge>{/if}
      {#if d.disk.asleep && !(burn && !burn.finished)}<Badge>{t("disk-asleep")}</Badge>{/if}
      {#if !(d.disk.asleep && d.disk.health === "unknown")}<Badge tone={healthTone[d.disk.health]}>{t(`health-${d.disk.health}`)}</Badge>{/if}
    {/snippet}
  </Row>
{/snippet}

{#if cleanups.length}
  <Section title={t("disks-cleanup-title")} description={t("disks-cleanup-description")}>
    {#each cleanups as c (c.disk)}
      <Row icon="hard-drive" title={diskName(c.disk, c.byId)} subtitle={t("disks-cleanup-row", { pool: c.pool, reason: c.reason })}>
        {#snippet trailing()}
          <Button
            onclick={() => {
              retrying = { disk: c.disk, name: diskName(c.disk, c.byId) };
              retryOpen = true;
            }}>{t("disks-cleanup-retry")}</Button
          >
        {/snippet}
      </Row>
    {/each}
  </Section>
{/if}
{#if unused.length}
  <Section title={t("disks-unused-title")} description={t("disks-unused-description")}>
    {#each unused as d (d.disk.id)}{@render disk(d, false)}{/each}
  </Section>
{/if}
{#if inUse.length}
  <Section title={t("disks-in-use-title")}>
    {#each inUse as d (d.disk.id)}{@render disk(d, true)}{/each}
  </Section>
{/if}
{#if foreign.length}
  <Section title={t("disks-foreign-title")} description={t("disks-foreign-description")}>
    {#each foreign as d (d.disk.id)}{@render disk(d, true)}{/each}
  </Section>
{/if}

<ChangeDialog
  bind:open={retryOpen}
  title={t("disks-cleanup-retry-title", { disk: retrying?.name ?? "" })}
  confirm={t("disks-cleanup-confirm")}
  destructive
  done={t("disks-cleanup-done", { disk: retrying?.name ?? "" })}
  request={() => (retrying ? { operation: "disk-cleanup", params: { disk: retrying.disk } } : null)}
  ondone={() => onchanged()}
/>

{#if chosen}
  <DiskDetails bind:open={detailsOpen} disk={chosen} burnIn={burnInOf(chosen.disk.id)} {loadSmart} onchanged={() => { refreshBurnIns(); onchanged(); }} />
{/if}
