<script lang="ts">
  import { t } from "../i18n";
  import { Button, Segmented } from "../ui";
  import { driveName } from "./drives";
  import type { DiskInfo } from "./layout";

  let { choices, target, busy, attach }: {
    choices: DiskInfo[];
    target: string;
    busy: boolean;
    attach: (mode: string, members: string[]) => Promise<void>;
  } = $props();

  let mode = $state("writeThrough");
  let members = $state<string[]>([]);
  const valid = $derived(members.length >= (mode === "writeBack" ? 2 : 1)
    && members.every((id) => choices.some((d) => d.memberGuid === id)));
</script>

<details data-form>
  <summary>{t("smart-cache-attach")}</summary>
  {#if choices.length}
    {#each choices as disk (disk.memberGuid)}
      <label>
        <input type="checkbox" value={disk.memberGuid} bind:group={members}
          disabled={busy || (members.length >= 2 && !members.includes(disk.memberGuid))} />
        {driveName(disk, t)} · {disk.serial || disk.memberGuid}
      </label>
    {/each}
    <Segmented
      label={t("folder-role-cache")}
      options={[{ value: "writeThrough", label: t("folder-cache-read") }, { value: "writeBack", label: t("folder-cache-both") }]}
      bind:value={mode}
    />
    {#if mode === "writeBack"}<p role="alert">{t("smart-write-back-risk")}</p>{/if}
    <p>{t("folder-warn-cache")}</p>
    <p>{t("smart-cache-pause")}</p>
    <Button {target} size="md" disabled={busy} invalid={!valid && t(mode === "writeBack" ? "form-two-ssds" : "pool-change-cache-disks")} onclick={() => attach(mode, members)}>{t("smart-cache-attach")}</Button>
  {:else}
    <p>{t("ui-smart-pool-add-another-ssd-to-the-pool")}</p>
  {/if}
</details>

<style>
  summary { cursor: pointer; }
  label { display: block; margin-block: 0.5rem; }
  p { color: var(--enz-text-muted); }
  [role="alert"] { color: var(--enz-text); font-weight: 600; }
</style>
