<script lang="ts">
  import { Row, Badge } from "../../lib/ui";
  import { t } from "../../lib/i18n";
  import { folderLayout, renewalMessage, type Pool, type Folder } from "../../lib/storage/smart";
  let { pool, folder, select }: { pool: Pool; folder: Folder; select: () => void } = $props();
  const layout = $derived(folderLayout(pool.inventory, folder.area));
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
    : [t(layout.label), sharing, folder.snapshots + " "+t("ui-smart-folder-snapshots")].join(" · ")}
  detail={checked == null ? t("ui-smart-pool-file-coverage-not-checked") : checked + " "+t("ui-smart-pool-files-outside-protection-checks")}
>
  {#snippet trailing()}{#if !layout.readable}<Badge tone="warning">{t("ui-smart-pool-unavailable")}</Badge>{/if}{/snippet}
</Row>
