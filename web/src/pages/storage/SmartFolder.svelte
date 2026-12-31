<script lang="ts">
  import { Row, Badge } from "../../lib/ui";
  import { dateLocale, t } from "../../lib/i18n";
  import { folderLayout, holdMessage, opening, parityOutlook, type Pool, type Folder } from "../../lib/storage/smart";
  let { pool, folder, select }: { pool: Pool; folder: Folder; select: () => void } = $props();
  const layout = $derived(folderLayout(pool.inventory, folder.area));
  const checked = $derived(pool.audit?.folders?.[folder.id]?.uncheckedFiles);
  const hold = $derived(!folder.editors?.length ? holdMessage(folder, pool.inventory, t, pool) : null);
  const sharing = $derived(
    folder.changingAccess ? t("smart-changing-access") : layout.growing ? t("smart-expand-closed") : folder.publication?.length
      ? folder.editors?.length
            ? t("ui-smart-pool-shared-with")+" " + folder.publication.join(", ") + " "+t("ui-smart-pool-can-edit")+" " + folder.editors.join(", ")
            : hold
              ? t("ui-smart-folder-shared-read-only")+" " + folder.publication.join(", ") + " · " + hold
              : t("ui-smart-folder-shared-read-only")+" " + folder.publication.join(", ")
      : layout.shortRecovery && folder.grants.length ? t("change-planning")
      : folder.publication
        ? [t("ui-smart-pool-not-shared"), !layout.readable ? hold : null].filter(Boolean).join(" · ")
        : t("ui-smart-pool-sharing-unknown"),
  );
  const paritySet = $derived(pool.inventory?.paritySets?.find((p) => p.fs_uuid === folder.area) ?? null);
  const outlook = $derived(paritySet && parityOutlook(pool.inventory, paritySet));
  const failureSummary = $derived(outlook && t(outlook));
</script>

<Row
  icon="folder"
  title={folder.name + " · " + pool.inventory?.name}
  onclick={select}
  subtitle={folder.retainedUntil
    ? (folder.retainedFrom ? t("ui-smart-folder-old-copy") : t("ui-smart-folder-deleted")) +
      " "+t("ui-smart-folder-kept-until")+" " +
      new Date(folder.retainedUntil * 1000).toLocaleDateString(dateLocale())
    : [t(layout.label), ...(folder.share && folder.share !== folder.name ? [t("smart-share-as", { name: folder.share })] : []), sharing, folder.snapshots + " " + t(folder.snapshots === 1 ? "ui-smart-folder-snapshot-one" : "ui-smart-folder-snapshots")].join(" · ")}
  detail={failureSummary ?? (checked == null ? t(pool.inventory?.scrubVerified && !folder.retired ? "check-verified" : "ui-smart-pool-file-coverage-not-checked") : checked + " "+t("ui-smart-pool-files-outside-protection-checks"))}
>
  {#snippet trailing()}{#if opening(pool)}<Badge tone="neutral">{t("backups-preparing")}</Badge>{:else if !layout.readable}<Badge tone="warning">{t("ui-smart-pool-unavailable")}</Badge>{:else if folder.full && !folder.retainedUntil}<Badge tone="warning">{t("smart-full")}</Badge>{:else if pool.checkFindings?.areas.includes(folder.area)}<Badge tone="warning">{t("health-attention")}</Badge>{/if}{/snippet}
</Row>
