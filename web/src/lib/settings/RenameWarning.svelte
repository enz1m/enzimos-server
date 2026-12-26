<script lang="ts">
  import { api } from "../api/client";
  import { t } from "../i18n";
  import { Button, Dialog } from "../ui";

  let { busy, confirm }: { busy: boolean; confirm: () => void } = $props();
  let open = $state(false);
  let devices = $state<string[]>([]);

  export async function check(reviewed: boolean) {
    const offline = await api.offlineDevices();
    if (offline.length && (!reviewed || offline.some((name) => !devices.includes(name)))) {
      devices = offline;
      open = true;
      return false;
    }
    open = false;
    return true;
  }
</script>

<Dialog bind:open icon="triangle-alert" title={t("net-rename-title")}>
  <p>{t("net-rename-offline")}</p>
  <ul>{#each devices as device}<li>{device}</li>{/each}</ul>
  {#snippet actions()}
    <Button disabled={busy} onclick={() => (open = false)}>{t("cancel")}</Button>
    <Button variant="primary" disabled={busy} onclick={confirm}>{t("net-rename-title")}</Button>
  {/snippet}
</Dialog>
