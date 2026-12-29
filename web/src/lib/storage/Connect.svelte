<script lang="ts" module>
  export const devices = [
    { value: "windows", label: "Windows" },
    { value: "mac", label: "Mac" },
    { value: "iphone", label: "iPhone, iPad" },
    { value: "android", label: "Android" },
    { value: "linux", label: "Linux" },
  ];
  export const address = (device: string, server: string, share: string) =>
    device === "windows" ? `\\\\${server}\\${share}` : `smb://${server}/${share}`;
</script>

<script lang="ts">
  import { t } from "../i18n";
  import { Button, Segmented, Select, showToast } from "../ui";

  let {
    server,
    share,
    guest = false,
    timeMachine = false,
    device = $bindable("windows"),

  }: { server: string; share: string; guest?: boolean; timeMachine?: boolean; device?: string; title?: string } = $props();
  const url = $derived(address(device, server, share));
  const title = $derived(t("connect-device"));
  async function copy() {
    try {
      await navigator.clipboard.writeText(url);
      showToast("success", t("share-password-copied"));
    } catch {
      showToast("error", t("connect-copy-failed"));
    }
  }
</script>

<div class="connect">
    <div class="top">
      <h3>{title}</h3>
      <span class="wide"><Segmented label={title} options={devices.map(({ value, label }) => ({ value, label }))} bind:value={device} /></span>
      <span class="narrow"><Select label={title} options={devices.map(({ value, label }) => ({ value, label }))} bind:value={device} /></span>
    </div>
  <p>{t("connect-" + device)}</p>
  <div class="address">
    <code>{url}</code>
    <Button variant="ghost" icon="copy" onclick={copy} label={t("connect-copy", { url })}>{t("share-password-copy")}</Button>
  </div>
  <p>{t(guest ? "share-public-hint" : "connect-login")}</p>
  {#if timeMachine && device === "mac"}
    <p class="tm">{t("connect-tm", { share, server })}</p>
  {/if}
</div>

<style>
  .connect { display: flex; flex-direction: column; gap: var(--enz-space-5); container-type: inline-size; }
  .top { display: flex; align-items: center; justify-content: space-between; gap: var(--enz-space-6); }
  h3 { margin: 0; font-size: 14px; font-weight: var(--enz-weight-bold); }
  p { margin: 0; font-size: var(--enz-text-footnote); color: var(--enz-text-muted); line-height: 1.45; }
  .tm { padding-top: var(--enz-space-5); border-top: 1px solid var(--enz-border); }
  .address {
    display: flex; align-items: center; justify-content: space-between; gap: var(--enz-space-4);
    padding: var(--enz-space-2) var(--enz-space-2) var(--enz-space-2) var(--enz-space-6);
    border-radius: var(--enz-radius-md, 8px); background: var(--enz-surface-alt);
  }
  code { font-family: var(--enz-font-mono); font-size: 13px; color: var(--enz-text); user-select: all; overflow-wrap: anywhere; }
  .narrow { display: none; }
  @container (max-width: 540px) { .wide { display: none; } .narrow { display: block; } }
</style>
