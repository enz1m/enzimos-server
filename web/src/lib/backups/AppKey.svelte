<script lang="ts">
  import { api } from "../api/client";
  import { t } from "../i18n";
  import { Button, Icon } from "../ui";

  let {
    saved,
    disabled = false,
    onsaved,
    onerror,
  }: { saved: boolean; disabled?: boolean; onsaved: () => void; onerror: (error: unknown) => void } = $props();
  let busy = $state(false);

  async function download() {
    busy = true;
    try {
      const { key } = await api.appBackup<{ key: string }>("key");
      const link = document.createElement("a");
      link.href = URL.createObjectURL(new Blob([key + "\n"], { type: "text/plain" }));
      link.download = "enzimos-app-backup-key.txt";
      link.click();
      setTimeout(() => URL.revokeObjectURL(link.href), 1000);
      await api.appBackup("key-saved");
      onsaved();
    } catch (e) {
      onerror(e);
    } finally {
      busy = false;
    }
  }
</script>

<div class="key" class:missing={!saved}>
  {#if !saved}<Icon name="triangle-alert" size={16} />{/if}
  <p>
    {#if !saved}<strong>{t("app-key-title")}</strong>{/if}
    {t(saved ? "app-backup-key-help" : "app-key-body")}
  </p>
  <Button icon="download" disabled={busy || disabled} onclick={download}>{t("app-backup-key")}</Button>
</div>

<style>
  .key { display: flex; flex-wrap: wrap; align-items: center; gap: var(--enz-space-6); }
  .missing { padding: 10px 14px; border-radius: var(--enz-radius-md); background: var(--enz-warning-soft); color: var(--enz-tone-warning-fg); }
  p { flex: 1 1 220px; margin: 0; font-size: var(--enz-text-footnote); color: var(--enz-text-muted); }
  .missing p { color: inherit; }
  strong { display: block; }
</style>
