<script lang="ts">
  import Mounts from "./Mounts.svelte";
  import {stable,eligible,same} from "../../lib/storage/smart";
  import { onMount } from "svelte";
  import { api, type BurnIn, type SmartDetails } from "../../lib/api/client";
  import type { StorageOverview } from "../../lib/api/generated/StorageOverview";
  import DiskDetails from "../../lib/storage/DiskDetails.svelte";
  import { bytes } from "../../lib/format";
  import { t } from "../../lib/i18n";
  import { roleLabel, roleNote, transportName } from "../../lib/storage/roles";
  import { Badge, Button, Row, Section } from "../../lib/ui";
  import { pollVisible } from "../../lib/poll";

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
    return pollVisible(() => burnIns.some((b) => !b.finished) && refreshBurnIns(), 10_000);
  });
  const burnInOf = (id: string) => burnIns.find((b) => b.disk === id);
  let chosen = $state<Entry | null>(null);
  $effect(() => {
    if (chosen && !storage.disks.some((d) => chosen && same(stable(d), stable(chosen)))) {
      chosen = null;
      detailsOpen = false;
    }
  });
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
  const ours = (d: Entry) => d.role.kind === "system" || d.role.kind === "pool" || d.role.kind === "inUse";
  const testing=(d:Entry)=>burnIns.some(b=>b.disk===d.disk.id&&!b.finished);
  const unused = $derived(storage.disks.filter((d) => eligible(d)&&!testing(d)));
  const inUse = $derived(storage.disks.filter(d=>ours(d)||(eligible(d)&&testing(d))));
  const foreign = $derived(storage.disks.filter((d) => d.role.kind !== "empty" && !ours(d)));
  // Serials more than one disk reports: those rows show the WWN too.
  const repeated = $derived(new Set(storage.disks.map((d) => d.disk.serial).filter((s, i, all) => s && all.indexOf(s) !== i)));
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
    subtitle={[t("disk-line", { device: d.disk.name, size: bytes(d.disk.sizeBytes), transport: transportName(d.disk.transport) }), d.disk.serial, repeated.has(d.disk.serial) && d.disk.id.startsWith("wwn-") ? d.disk.id.slice(4) : "", note, d.identityShared ? t("disk-identity-shared") : "", ...d.disk.healthNotes.filter(() => d.disk.health !== "unknown")]
      .filter(Boolean)
      .join(" · ")}
  >
    {#snippet trailing()}
      {#if d.disk.temperatureCelsius != null}<span>{d.disk.temperatureCelsius} °C</span>{/if}
      {#if burn && !burn.finished}<Badge tone="accent">{t("burn-in-badge-running", { percent: burn.percent })}</Badge>{:else if burn?.result === "failed"}<Badge tone="error">{t("burn-in-badge-failed")}</Badge>{:else if burn?.result === "passed"}<Badge tone="success">{t("burn-in-badge-passed")}</Badge>{:else if burn?.result === "incomplete"}<Badge tone="warning">{t("burn-in-badge-incomplete")}</Badge>{/if}
      {#if showRole && !testing(d)}<Badge>{role.label}</Badge>{/if}
      {#if d.disk.asleep && !(burn && !burn.finished)}<Badge>{t("disk-asleep")}</Badge>{/if}
      {#if !(d.disk.asleep && d.disk.health === "unknown")}<Badge tone={healthTone[d.disk.health]}>{t(`health-${d.disk.health}`)}</Badge>{/if}
    {/snippet}
  </Row>
{/snippet}

<Mounts disks={foreign.filter((d) => !testing(d))} {onchanged} />

{#if !storage.disks.length}<Section><Row icon="hard-drive" title={t("disks-empty")}/></Section>{/if}
{#if unused.length}
  <Section title={t("disks-unused-title")} description={t("disks-unused-description")}>
    {#each unused as d (d.disk.name)}{@render disk(d, false)}{/each}
  </Section>
{/if}
{#if inUse.length}
  <Section title={t("disks-in-use-title")}>
    {#each inUse as d (d.disk.name)}{@render disk(d, true)}{/each}
  </Section>
{/if}
{#if foreign.length}
  <Section title={t("disks-foreign-title")} description={t("disks-foreign-description")}>
    {#each foreign as d (d.disk.name)}{@render disk(d, true)}{/each}
  </Section>
{/if}

{#if chosen && storage.disks.some(d=>chosen && same(stable(d),stable(chosen)))}
  <DiskDetails bind:open={detailsOpen} disk={chosen} burnIn={burnInOf(chosen.disk.id)} {loadSmart} onchanged={() => { refreshBurnIns(); onchanged(); }} />
{/if}
