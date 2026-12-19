<script lang="ts">
  import { Row, Badge } from "../../lib/ui";
  import { t } from "../../lib/i18n";
  import { renewalMessage, type Pool, type Folder } from "../../lib/storage/smart";
  let { pool, folder, select }: { pool: Pool; folder: Folder; select: () => void } = $props();
  const level = $derived(pool.inventory?.areas.find((a) => a.id === folder.area));
  const binding = $derived(pool.inventory?.bindings.find((b) => b.fs_uuid === folder.area));
  const paritySet = $derived(pool.inventory?.paritySets?.find((ps) => ps.fs_uuid === folder.area));
  const parityStatus = $derived(
    paritySet ? pool.inventory?.paritySetStatus?.find((ps) => ps.homeId === paritySet.home_id) : undefined,
  );
  const layoutLabel = $derived(
    paritySet
      ? "Distributed parity"
      : level?.preset === "fast" && binding?.legs.length === 1
        ? "Unsafe"
        : t("smart-" + level?.preset),
  );
  const isReadable = $derived(
    paritySet ? Boolean(parityStatus ? parityStatus.mounted : paritySet.state === "ready") : Boolean(level?.readable),
  );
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
    : [layoutLabel, sharing, folder.snapshots + " snapshots"].join(" · ")}
  detail={checked == null ? "File coverage not checked" : checked + " files outside protection checks"}
>
  {#snippet trailing()}{#if !isReadable}<Badge tone="warning">Unavailable</Badge>{/if}{/snippet}
</Row>
