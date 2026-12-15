<script lang="ts">
  import type { StorageOverview } from "../../lib/api/generated/StorageOverview";
  import { bytes } from "../../lib/format";
  import { t } from "../../lib/i18n";
  import { roleLabel, roleNote, transportName } from "../../lib/storage/roles";
  import { Badge, PageHeader, Row, Section } from "../../lib/ui";

  let { storage }: { storage: StorageOverview } = $props();
  type Entry = StorageOverview["disks"][number];
  const ours = (d: Entry) => d.role.kind === "system" || d.role.kind === "pool";
  const unused = $derived(storage.disks.filter((d) => d.role.kind === "empty"));
  const inUse = $derived(storage.disks.filter(ours));
  const foreign = $derived(storage.disks.filter((d) => d.role.kind !== "empty" && !ours(d)));
  const healthTone = { good: "success", attention: "warning", failing: "error", unknown: "neutral" } as const;
</script>

<PageHeader title={t("disks-page-title")} description={t("disks-page-description")} />

{#snippet disk(d: Entry, showRole: boolean)}
  {@const role = roleLabel(d.role)}
  {@const note = roleNote(d.role)}
  <Row
    icon="hard-drive"
    title={d.disk.model || d.disk.name}
    subtitle={[t("disk-line", { device: d.disk.name, size: bytes(d.disk.sizeBytes), transport: transportName(d.disk.transport) }), d.disk.serial, note, ...d.disk.healthNotes.filter(() => d.disk.health !== "unknown")]
      .filter(Boolean)
      .join(" · ")}
  >
    {#snippet trailing()}
      {#if showRole}<Badge>{role.label}</Badge>{/if}
      <Badge tone={healthTone[d.disk.health]}>{t(`health-${d.disk.health}`)}</Badge>
    {/snippet}
  </Row>
{/snippet}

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
