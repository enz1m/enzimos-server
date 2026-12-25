<script lang="ts">
  // The changes to one disk: testing it before use, stopping that, and erasing it.
  import type { StorageDisk } from "../api/generated/StorageDisk";
  import { bytes } from "../format";
  import { t } from "../i18n";
  import { Select } from "../ui";
  import ChangeDialog from "./ChangeDialog.svelte";
  import { driveName } from "./drives";

  let {
    disk,
    burnOpen = $bindable(false),
    stopOpen = $bindable(false),
    eraseOpen = $bindable(false),
    freeOpen = $bindable(false),
    onchanged,
    onerased = onchanged,
  }: {
    disk: StorageDisk;
    burnOpen?: boolean;
    stopOpen?: boolean;
    eraseOpen?: boolean;
    freeOpen?: boolean;
    onchanged: () => void;
    onerased?: () => void;
  } = $props();

  let mode = $state("write");
  const name = $derived(driveName(disk.disk, t));
  const hours = $derived(Math.max(1, Math.round(((Number(disk.disk.sizeBytes) / (150 * 1024 * 1024)) * (mode === "write" ? 8 : 1)) / 3600)));
  const facts = $derived([
    { label: t("disk-fact-disk"), value: name },
    { label: t("files-size"), value: bytes(disk.disk.sizeBytes) },
    ...(disk.disk.serial ? [{ label: t("disk-fact-serial"), value: disk.disk.serial }] : []),
  ]);
</script>

<ChangeDialog
  bind:open={burnOpen}
  icon="scan-search"
  {facts}
  title={t("burn-in-title", { model: name })}
  confirm={mode === "write" ? t("burn-in-confirm-write") : t("burn-in-confirm-read")}
  destructive={mode === "write"}
  done={t("burn-in-started-toast")}
  request={() => ({ operation: "disk-burn-in", params: { disk: disk.disk.id, mode } })}
  ondone={onchanged}
>
  {#snippet form()}
    <div class="form">
      <p>{t("burn-in-explain")}</p>
      <div class="line"><span>{t("burn-in-mode")}</span><Select label={t("burn-in-mode")} bind:value={mode} options={[{ value: "write", label: t("burn-in-mode-write") }, { value: "read", label: t("burn-in-mode-read") }]} /></div>
      <p>{t(`burn-in-mode-${mode}-hint`, { hours })}</p>
    </div>
  {/snippet}
</ChangeDialog>

<ChangeDialog
  bind:open={eraseOpen}
  icon="trash-2"
  {facts}
  title={t("disk-erase-title", { disk: name })}
  confirm={t("disk-erase-confirm")}
  destructive
  done={t("disk-erase-done", { disk: name })}
  request={() => ({ operation: "disk-erase", params: { disk: disk.disk.id } })}
  ondone={onerased}
/>

<ChangeDialog
  bind:open={freeOpen}
  icon="hard-drive"
  {facts}
  title={t("disk-release-title", { disk: name })}
  confirm={t("disk-release")}
  destructive
  done={t("disk-release-done", { disk: name })}
  request={() => ({ operation: "vm-disk-free", params: { disk: disk.disk.id } })}
  ondone={onchanged}
>
  {#snippet form()}
    <div class="form"><p>{t("disk-release-explain", { vm: disk.role.kind === "vm" ? disk.role.vm : "", pool: disk.role.kind === "vm" ? disk.role.pool : "" })}</p></div>
  {/snippet}
</ChangeDialog>

<ChangeDialog
  icon="hard-drive"
  bind:open={stopOpen}
  title={t("burn-in-stop-title")}
  confirm={t("burn-in-stop")}
  destructive
  done={t("burn-in-stopped-toast")}
  request={() => ({ operation: "disk-burn-in-stop", params: { disk: disk.disk.id } })}
  ondone={onchanged}
/>

<style>
  .form { display: flex; flex-direction: column; gap: var(--enz-space-5); color: var(--enz-text); }
  .form p { margin: 0; font-size: var(--enz-text-footnote); color: var(--enz-text-muted); line-height: 1.45; }
  .line { display: flex; align-items: center; justify-content: space-between; gap: var(--enz-space-6); }
</style>
