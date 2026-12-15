<script lang="ts">
  import { api } from "../lib/api/client";
  import type { Session } from "../lib/api/generated/Session";
  import { describe } from "../lib/errors";
  import { t } from "../lib/i18n";
  import { AuthCard, Button, TextField } from "../lib/ui";

  let { code: initialCode = "", onsignedin }: { code?: string; onsignedin: (session: Session) => void } = $props();
  // The console's code only prefills the field; typing replaces it.
  // svelte-ignore state_referenced_locally
  let code = $state(initialCode);
  let name = $state("admin");
  let password = $state("");
  let confirm = $state("");
  let error = $state("");
  let busy = $state(false);

  async function submit(event: SubmitEvent) {
    event.preventDefault();
    error = "";
    if (password !== confirm) {
      error = t("setup-passwords-differ");
      return;
    }
    busy = true;
    try {
      const result = await api.setup(code.trim(), name.trim(), password);
      if (result.status === "signedIn") onsignedin(result.session);
    } catch (e) {
      error = describe(e);
    } finally {
      busy = false;
    }
  }
</script>

<AuthCard title={t("setup-title")} intro={t("setup-intro")}>
  <form onsubmit={submit}>
    <TextField label={t("setup-code")} bind:value={code} placeholder="0000-0000-0000" autocomplete="one-time-code" />
    <TextField label={t("setup-name")} bind:value={name} autocomplete="username" />
    <TextField label={t("setup-password")} type="password" bind:value={password} autocomplete="new-password" />
    <TextField label={t("setup-password-confirm")} type="password" bind:value={confirm} autocomplete="new-password" />
    {#if error}<p class="error" role="alert">{error}</p>{/if}
    <Button type="submit" variant="primary" size="lg" disabled={busy}>{t("setup-submit")}</Button>
  </form>
</AuthCard>

<style>
  form { display: flex; flex-direction: column; gap: var(--enz-space-7); }
  .error { margin: 0; color: var(--enz-error); }
</style>
