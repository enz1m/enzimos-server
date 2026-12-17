<script lang="ts">
  // Downloading the encrypted settings backup, which a new system disk can
  // be set up from.
  import { ApiFailure, api } from "../api/client";
  import { describe } from "../errors";
  import { t } from "../i18n";
  import { Button, Dialog, Row, TextField, showToast } from "../ui";

  let { download = api.configBackup, preview = false }: { download?: typeof api.configBackup; preview?: boolean } = $props();
  // svelte-ignore state_referenced_locally
  let open = $state(preview);
  let passphrase = $state("");
  let confirm = $state("");
  let password = $state("");
  let busy = $state(false);
  let errors = $state<{ passphrase?: string; confirm?: string; password?: string; form?: string }>({});

  function start() {
    passphrase = confirm = password = "";
    errors = {};
    open = true;
  }

  async function submit(event?: Event) {
    event?.preventDefault();
    errors = {};
    if (passphrase.length < 12) {
      errors = { passphrase: t("config-backup-short") };
      return;
    }
    if (passphrase !== confirm) {
      errors = { confirm: t("config-backup-differ") };
      return;
    }
    busy = true;
    try {
      const { blob, name } = await download(passphrase, password);
      const a = document.createElement("a");
      a.href = URL.createObjectURL(blob);
      a.download = name;
      a.click();
      URL.revokeObjectURL(a.href);
      open = false;
      showToast("success", t("config-backup-done"), t("config-backup-done-hint"));
    } catch (e) {
      const message = describe(e);
      if (e instanceof ApiFailure && e.code === "wrong-password") errors = { password: message };
      else if (e instanceof ApiFailure && e.code === "passphrase-short") errors = { passphrase: message };
      else errors = { form: message };
    } finally {
      busy = false;
    }
  }
</script>

<Row icon="file-lock" title={t("config-backup")} subtitle={t("config-backup-hint")}>
  {#snippet trailing()}<Button icon="download" onclick={start}>{t("config-backup-download")}</Button>{/snippet}
</Row>

<Dialog bind:open title={t("config-backup-title")}>
  <form onsubmit={submit}>
    <p class="hint">{t("config-backup-intro")}</p>
    <TextField label={t("config-backup-passphrase")} type="password" bind:value={passphrase} autocomplete="new-password" hint={t("config-backup-passphrase-hint")} error={errors.passphrase} />
    <TextField label={t("config-backup-confirm")} type="password" bind:value={confirm} autocomplete="new-password" error={errors.confirm} />
    <TextField label={t("config-backup-password")} type="password" bind:value={password} autocomplete="current-password" error={errors.password} />
    {#if errors.form}<p class="error" role="alert">{errors.form}</p>{/if}
  </form>
  {#snippet actions()}
    <Button onclick={() => (open = false)}>{t("cancel")}</Button>
    <Button variant="primary" onclick={() => submit()} icon="download" disabled={busy || !passphrase || !password}>{t("config-backup-download")}</Button>
  {/snippet}
</Dialog>

<style>
  form { display: flex; flex-direction: column; gap: var(--enz-space-6); }
  .hint { margin: 0; color: var(--enz-text-muted); font-size: var(--enz-text-label); }
  .error { margin: 0; color: var(--enz-error); }
</style>
