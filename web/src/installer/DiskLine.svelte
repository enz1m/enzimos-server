<script lang="ts">
  import Icon from "../lib/ui/Icon.svelte";
  import { installer, type Disk } from "./installer.svelte";

  let { disk }: { disk: Disk } = $props();
  const { t, text } = installer;
</script>

<span class="disk">
  <Icon name={disk.kind.key === "disk-kind-usb" ? "usb" : "hard-drive"} size={22} />
  <span class="text">
    <span class="name">{disk.model || disk.name} · {disk.size}</span>
    <span class="detail">{text(disk.kind)} · {disk.serial ? t("disk-serial", { serial: disk.serial }) : t("disk-serial-none")} · {disk.name}</span>
    <span class="detail" class:data={disk.erase}>{text(disk.refused ?? disk.holds)}</span>
  </span>
</span>

<style>
  .disk { display: flex; align-items: center; gap: var(--enz-space-6); }
  .text { display: flex; flex-direction: column; gap: var(--enz-space-1); min-width: 0; }
  .name { font-weight: var(--enz-weight-semibold); }
  .detail { font-size: var(--enz-text-footnote); color: var(--enz-text-muted); overflow-wrap: anywhere; }
  .data { color: var(--enz-tone-warning-fg); }
</style>
