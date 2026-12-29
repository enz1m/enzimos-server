<script lang="ts">
  import { validate } from "../ui/validation";
  import { backupHomes } from "../storage/homes";
  // New sign-in details for a place that refuses the old ones.
  import { api, keepAsking } from "../api/client";
  import { describe } from "../errors";
  import { t } from "../i18n";
  import { Button, TextArea, TextField } from "../ui";
  import { cloudTitle } from "./names";
  import type { CloudStatus } from "./model";

  let { dest, onfixed }: { dest: CloudStatus; onfixed: () => void } = $props();
  const ssh = $derived(dest.plan?.kind === "sftp");
  let access = $state(""), secret = $state("");
  let busy = $state(false), error = $state("");

  async function save() {
    busy = true;
    error = "";
    const destinationId = dest.id;
    try {
      let status = await api.cloudBackup<CloudStatus>("update-credentials", { destinationId, access: access.trim(), secret });
      while (status.job && !status.job.done) {
        await new Promise((r) => setTimeout(r, 1000));
        status = await keepAsking(() => api.cloudBackup<CloudStatus>("status", { destinationId }));
      }
      if (status.job?.error) {
        error = status.job.error;
        return;
      }
      access = secret = "";
      await api.cloudBackup("backup", { destinationId });
      onfixed();
    } catch (e) {
      error = describe(e);
    } finally {
      busy = false;
    }
  }
</script>

<form use:validate={() => !access.trim() || !secret.trim()} onsubmit={(e) => { e.preventDefault(); void save(); }}>
  <p>{t("backups-fix-hint")}</p>
  <TextField label={t(ssh ? "ui-cloud-ssh-user" : "ui-cloud-access-key")} autocomplete="off" bind:value={access} />
  {#if ssh}
    <TextArea label={t("ui-cloud-private-key")} bind:value={secret} />
  {:else}
    <TextField label={t("ui-cloud-secret-key")} type="password" autocomplete="off" bind:value={secret} />
  {/if}
  {#if error}<p class="error" role="alert">{error}</p>{/if}
  <div><Button target={cloudTitle(dest, $backupHomes)} variant="primary" disabled={busy} invalid={!access.trim() || !secret.trim()} onclick={save}>{t("backups-fix-save")}</Button></div>
</form>

<style>
  form { display: grid; gap: var(--enz-space-5); max-width: 460px; padding: 4px 10px 14px 38px; }
  p { margin: 0; font-size: var(--enz-text-footnote); color: var(--enz-text-muted); }
  .error { color: var(--enz-tone-error-fg); }
  @media (max-width: 640px) { form { padding-inline-start: 10px; } }
</style>
