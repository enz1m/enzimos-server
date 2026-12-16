<script lang="ts">
  import { ApiFailure, api } from "../lib/api/client";
  import type { Session } from "../lib/api/generated/Session";
  import { describe } from "../lib/errors";
  import { t } from "../lib/i18n";
  import { browserTimeZone, browserTimeZones, zoneLabel } from "../lib/timezones";
  import { AuthCard, Button, SelectField, TextField } from "../lib/ui";

  let { code: initialCode = "", onsignedin }: { code?: string; onsignedin: (session: Session) => void } = $props();
  // The console's code only prefills the field; typing replaces it.
  // svelte-ignore state_referenced_locally
  let code = $state(initialCode);
  let name = $state("admin");
  let password = $state("");
  let confirm = $state("");
  let timeZone = $state(browserTimeZone());
  const zones = browserTimeZones().map((z) => ({ value: z, label: zoneLabel(z) }));
  let errors = $state<{ code?: string; name?: string; password?: string; confirm?: string; form?: string }>({});
  let busy = $state(false);

  async function submit(event: SubmitEvent) {
    event.preventDefault();
    errors = {};
    if (password !== confirm) {
      errors = { confirm: t("setup-passwords-differ") };
      return;
    }
    busy = true;
    try {
      const result = await api.setup(code.trim(), name.trim(), password, timeZone);
      if (result.status === "signedIn") onsignedin(result.session);
    } catch (e) {
      // Field problems show under their field; the rest above the actions.
      const code = e instanceof ApiFailure ? e.code : "";
      const message = describe(e);
      if (code === "password-too-short") errors = { password: message };
      else if (code === "invalid-name") errors = { name: message };
      else if (code === "forbidden") errors = { code: message };
      else errors = { form: message };
    } finally {
      busy = false;
    }
  }
</script>

<AuthCard title={t("setup-title")} intro={t("setup-intro")}>
  <form onsubmit={submit}>
    <TextField label={t("setup-code")} bind:value={code} placeholder="0000-0000-0000" autocomplete="one-time-code" error={errors.code} />
    <TextField label={t("setup-name")} bind:value={name} autocomplete="username" hint={t("setup-name-hint")} error={errors.name} />
    <TextField label={t("setup-password")} type="password" bind:value={password} autocomplete="new-password" hint={t("setup-password-hint")} error={errors.password} />
    <TextField label={t("setup-password-confirm")} type="password" bind:value={confirm} autocomplete="new-password" error={errors.confirm} />
    <SelectField label={t("setup-time-zone")} bind:value={timeZone} options={zones} hint={t("setup-time-zone-hint")} />
    {#if errors.form}<p class="error" role="alert">{errors.form}</p>{/if}
    <div class="actions"><Button type="submit" variant="primary" disabled={busy}>{t("setup-submit")}</Button></div>
  </form>
</AuthCard>

<style>
  form { display: flex; flex-direction: column; gap: var(--enz-space-7); }
  .error { margin: 0; color: var(--enz-error); }
  .actions { display: flex; justify-content: flex-end; gap: var(--enz-space-4); margin-top: var(--enz-space-2); }
</style>
