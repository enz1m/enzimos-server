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
  const paritySet = $derived(pool.inventory?.paritySets?.find((p) => p.fs_uuid === folder.area) ?? null);
  const failureSummary = $derived.by(() => {
    if (!paritySet) return null;
    if (paritySet.policy?.recipe?.p === 2) {
      return "Up to 2 disks fail: nothing lost (fixed double-parity set)";
    }
    const tiers = 1 + (paritySet.extra_tiers?.length ?? 0);
    return tiers > 1
      ? "1 disk fails: nothing lost · 2 disks in one group fail: that group's files lost, rest readable"
      : "1 disk fails: nothing lost · 2 disks fail: this parity set's files are lost";
  });
</script>

<Row
  icon="folder"
  title={folder.name + " · " + pool.inventory?.name}
  onclick={select}
  subtitle={folder.retainedUntil
    ? (folder.retainedFrom ? t("ui-smart-folder-old-copy") : t("ui-smart-folder-deleted")) +
      " "+t("ui-smart-folder-kept-until")+" " +
      new Date(folder.retainedUntil * 1000).toLocaleDateString()
    : [t(layout.label), sharing, folder.snapshots + " " + t(folder.snapshots === 1 ? "ui-smart-folder-snapshot-one" : "ui-smart-folder-snapshots")].join(" · ")}
  detail={failureSummary ?? (checked == null ? t("ui-smart-pool-file-coverage-not-checked") : checked + " "+t("ui-smart-pool-files-outside-protection-checks"))}
>
  {#snippet trailing()}{#if !layout.readable}<Badge tone="warning">{t("ui-smart-pool-unavailable")}</Badge>{/if}{/snippet}
</Row>
