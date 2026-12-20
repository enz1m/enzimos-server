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
      ? t("ui-smart-pool-distributed-parity")
      : level?.preset === "fast" && binding?.legs.length === 1
        ? t("ui-smart-pool-unsafe")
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
            ? t("ui-smart-pool-shared-with")+" " + folder.publication.join(", ") + " "+t("ui-smart-pool-can-edit")+" " + folder.editors.join(", ")
            : renewal
              ? t("ui-smart-folder-shared-read-only")+" " + folder.publication.join(", ") + " · " + renewal
              : t("ui-smart-folder-shared-read-only")+" " + folder.publication.join(", ")
      : folder.publication
        ? t("ui-smart-pool-not-shared")
        : t("ui-smart-pool-sharing-unknown"),
  );
</script>

<Row
  icon="folder"
  title={folder.name + " · " + pool.inventory?.name}
  onclick={select}
  subtitle={folder.retainedUntil
    ? (folder.retainedFrom ? t("ui-smart-folder-old-copy") : t("ui-smart-folder-deleted")) +
      " "+t("ui-smart-folder-kept-until")+" " +
      new Date(folder.retainedUntil * 1000).toLocaleDateString()
    : [layoutLabel, sharing, folder.snapshots + " "+t("ui-smart-folder-snapshots")].join(" · ")}
  detail={checked == null ? t("ui-smart-pool-file-coverage-not-checked") : checked + " "+t("ui-smart-pool-files-outside-protection-checks")}
>
  {#snippet trailing()}{#if !isReadable}<Badge tone="warning">{t("ui-smart-pool-unavailable")}</Badge>{/if}{/snippet}
</Row>
