<script lang="ts">
  import { Row, Badge } from "../../lib/ui";
  import { t } from "../../lib/i18n";
  import { renewalMessage, type Pool, type Folder } from "../../lib/storage/smart";
  let { pool, folder, select }: { pool: Pool; folder: Folder; select: () => void } = $props();
  const level = $derived(pool.inventory?.areas.find((a) => a.id === folder.area));
  const checked = $derived(pool.audit?.folders?.[folder.id]?.uncheckedFiles);
  const renewal = $derived(!folder.editors?.length ? renewalMessage(folder.renewalReason) : null);
  const sharing = $derived(
    folder.publication?.length
      ? folder.editors?.length
            ? "Shared with " + folder.publication.join(", ") + " · Can edit · " + folder.editors.join(", ")
            : renewal
              ? "Shared read-only · " + folder.publication.join(", ") + " · " + renewal
              : "Shared read-only · " + folder.publication.join(", ")
      : folder.publication
        ? "Not shared"
        : "Sharing unknown",
  );
</script>

<Row
  icon="folder"
  title={folder.name + " · " + pool.inventory?.name}
  onclick={select}
  subtitle={folder.retainedUntil
    ? (folder.retainedFrom ? "Old copy" : "Deleted") +
      " · Kept until " +
      new Date(folder.retainedUntil * 1000).toLocaleDateString()
    : [t("smart-" + level?.preset), sharing, folder.snapshots + " snapshots"].join(" · ")}
  detail={checked == null ? "File coverage not checked" : checked + " files outside protection checks"}
>
  {#snippet trailing()}{#if !level?.readable}<Badge tone="warning">Unavailable</Badge>{/if}{/snippet}
</Row>
