<script lang="ts">
  import { t } from "../i18n";
  import { Button, SelectField, TextField } from "../ui";
  import ChangeDialog from "./ChangeDialog.svelte";
  import { belongsElsewhere } from "./pools";

  let {
    dataset,
    path,
    snapshot,
    oldest = false,
    zfs,
    setAside = false,
    onchanged,
  }: {
    dataset: string;
    path?: string;
    snapshot?: string;
    oldest?: boolean;
    zfs: boolean;
    setAside?: boolean;
    onchanged: () => void;
  } = $props();
  let open = $state(false);
  let action = $state("");
  let typed = $state("");
  let quota = $state("");
  let compression = $state("");
  let recordsize = $state("");
  const object = $derived(snapshot ? dataset + "@" + snapshot : dataset);
  const destructive = $derived(["delete", "snapshot-delete", "rollback"].includes(action));
  // Deleting the folder asks for the password instead.
  const typesName = $derived(destructive && action !== "delete");
  const icons: Record<string, string> = { open: "folder-open", clone: "copy", rollback: "rotate-ccw", properties: "sliders-horizontal", delete: "trash-2", "snapshot-delete": "trash-2" };
  function start(next: string) {
    action = next;
    typed = quota = compression = recordsize = "";
    open = true;
  }
  function request() {
    if (typesName && typed !== object) return null;
    if (action === "clone" && !/^[a-z][a-z0-9_-]{0,31}$/.test(typed)) return null;
    if (action === "properties" && ((!quota && !compression && !recordsize) || (quota && !/^\d+$/.test(quota))))
      return null;
    return {
      operation: "dataset-change",
      params: {
        dataset,
        snapshot,
        action,
        ...(destructive
          ? { confirm: object }
          : action === "open"
            ? {}
          : action === "clone"
            ? { name: typed }
            : {
                ...(quota !== "" ? { quotaGiB: Number(quota) } : {}),
                ...(compression ? { compression } : {}),
                ...(recordsize ? { recordsize } : {}),
              }),
      },
    };
  }
  const options = (values: string[]) => [
    { value: "", label: t("ops-keep") },
    ...values.map((value) => ({ value, label: value })),
  ];
</script>

<div class="tools">
  {#if oldest && snapshot}
    <Button target={object} icon="trash-2" onclick={() => start("snapshot-delete")}>{t("smart-full-oldest")}</Button>
  {:else}
    {#each snapshot ? ["clone", "rollback", "snapshot-delete"] : setAside ? ["open"] : zfs ? ["properties", "delete"] : ["delete"] as item}
      <Button target={object} variant="ghost" onclick={() => start(item)}>{t("ops-" + item)}</Button>
    {/each}
  {/if}
</div>
{#if action}
  <ChangeDialog
    bind:open
    guard={object}
    icon={icons[action]}
    title={t("ops-" + action) + " · " + object}
    confirm={t("ops-" + action)}
    done={t("ops-done")}
    {destructive}
    {request}
    ondone={onchanged}
  >
    {#snippet form()}
      {#if destructive}
        <p>{t("ops-warn-" + action)}</p>
        {#if typesName}<TextField label={t("ops-type", { name: object })} bind:value={typed} />{/if}
      {:else if action === "open"}
        <p>{path && belongsElsewhere(path) ? t("ops-open-hint", { path }) : t("ops-open-closed-hint")}</p>
      {:else if action === "clone"}
        <TextField label={t("dataset-name")} bind:value={typed} />
      {:else}
        <TextField label={t("ops-quota")} bind:value={quota} hint={t("ops-quota-help")} />
        <SelectField
          label={t("ops-compression")}
          bind:value={compression}
          options={options(["off", "lz4", "zstd", "gzip"])}
        />
        <SelectField
          label={t("ops-recordsize")}
          bind:value={recordsize}
          options={options(["4K", "8K", "16K", "32K", "64K", "128K", "256K", "512K", "1M"])}
        />
      {/if}
    {/snippet}
  </ChangeDialog>
{/if}

<style>
  .tools {
    display: flex;
    flex-wrap: wrap;
    justify-content: flex-end;
    gap: var(--enz-space-1);
  }
</style>
