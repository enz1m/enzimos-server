<script lang="ts">
  import { validate } from "../ui/validation";
  // Downloading the encrypted settings backup, which a new system disk can be set up from.
  import { ApiFailure, api } from "../api/client";
  import { describe } from "../errors";
  import { t } from "../i18n";
  import { Button, Dialog, Row, TextField } from "../ui";

  let {
    download = api.configBackup,
    preview = false,
    open = $bindable(preview),
    ondownloaded,
  }: {
    download?: typeof api.configBackup;
    preview?: boolean;
    open?: boolean;
    ondownloaded?: (filename: string) => void;
  } = $props();
  let passphrase = $state("");
  let confirm = $state("");
  let password = $state("");
  let busy = $state(false);
  let errors = $state<{ passphrase?: string; confirm?: string; password?: string; form?: string }>({});

  let skipped = $state<string[]>([]);
  let done = $state("");
  function start() {
    done = "";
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
      const { blob, name, skipped: omitted } = await download(passphrase, password);
      skipped = omitted ?? [];
      const a = document.createElement("a");
      a.href = URL.createObjectURL(blob);
      a.download = name;
      a.click();
      URL.revokeObjectURL(a.href);
      done = name;
      ondownloaded?.(name);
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

<Dialog bind:open icon="file-lock" title={t("config-backup-title")}>
  {#if done}
    <div class="done" role="status">
      {#if skipped.length}
        <strong role="alert">{t("smart-backup-skipped", { names: skipped.join(", ") })}</strong>
      {:else}
        <strong>{t("config-backup-done")}</strong>
      {/if}
      <p>{t("config-backup-done-file", { file: done })}</p>
      <p>{t("config-backup-done-hint")}</p>
    </div>
  {:else}
  <form use:validate={() => passphrase.length < 12 || confirm !== passphrase || !password} onsubmit={submit}>
    <p class="hint">{t("config-backup-intro")}</p>
    <TextField label={t("config-backup-passphrase")} type="password" need={passphrase.length < 12 && t("config-backup-short")} bind:value={passphrase} autocomplete="new-password" hint={t("config-backup-passphrase-hint")} error={errors.passphrase} />
    <TextField label={t("config-backup-confirm")} type="password" need={(!confirm || confirm !== passphrase) && t("config-backup-differ")} bind:value={confirm} autocomplete="new-password" error={errors.confirm} />
    <TextField label={t("config-backup-password")} type="password" need={!password} bind:value={password} autocomplete="current-password" error={errors.password} />
    {#if errors.form}<p class="error" role="alert">{errors.form}</p>{/if}
  </form>
  {/if}
  {#snippet actions()}
    {#if done}
      <Button variant="primary" autofocus onclick={() => (open = false)}>{t("close")}</Button>
    {:else}
      <Button onclick={() => (open = false)}>{t("cancel")}</Button>
      <Button variant="primary" onclick={() => submit()} icon="download" disabled={busy} invalid={passphrase.length < 12 || confirm !== passphrase || !password}>{t("config-backup-download")}</Button>
    {/if}
  {/snippet}
</Dialog>

<style>
  form { display: flex; flex-direction: column; gap: var(--enz-space-6); }
  .hint { margin: 0; color: var(--enz-text-muted); font-size: var(--enz-text-label); }
  .error { margin: 0; color: var(--enz-error); }
  .done { display: flex; flex-direction: column; gap: var(--enz-space-3); }
  .done p { margin: 0; color: var(--enz-text-muted); }
</style>
