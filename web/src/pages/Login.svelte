<script lang="ts">
  import { onMount } from "svelte";
  import { api } from "../lib/api/client";
  import type { Session } from "../lib/api/generated/Session";
  import { describe } from "../lib/errors";
  import { t } from "../lib/i18n";
  import { AuthCard, Button, TextField } from "../lib/ui";

  let { server, onsignedin, pendingToken = "" }: {
    server: string;
    onsignedin: (session: Session) => void;
    /** Starts at the code step; for the demo page. */
    pendingToken?: string;
  } = $props();
  let name = $state("");
  let password = $state("");
  let code = $state("");
  // svelte-ignore state_referenced_locally
  let pending = $state(pendingToken);
  let error = $state(new URLSearchParams(location.search).get("sso") === "failed"
    ? "Single sign-on failed. Try again or use your local account." : "");
  let sso = $state(false);
  onMount(() => {
    void api.signInOptions().then(v => sso = v.enabled).catch(() => {});
  });
  let busy = $state(false);
  const isLocalConsole = typeof location !== "undefined" && (location.hostname === "127.0.0.1" || location.hostname === "localhost");
  const lanUrl = $derived(server ? `https://${server}.local` : "");

  async function run(step: () => Promise<void>) {
    error = "";
    busy = true;
    try {
      await step();
    } catch (e) {
      error = describe(e);
    } finally {
      busy = false;
    }
  }

  function signIn(event: SubmitEvent) {
    event.preventDefault();
    run(async () => {
      const result = await api.login(name.trim(), password);
      password = "";
      if (result.status === "signedIn") onsignedin(result.session);
      else pending = result.pendingToken;
    });
  }

  function sendCode(event: SubmitEvent) {
    event.preventDefault();
    run(async () => {
      const result = await api.loginCode(pending, code.trim());
      if (result.status === "signedIn") onsignedin(result.session);
    });
  }
</script>

{#if !pending}
  <AuthCard title={t("login-title", { server })}>
    <form onsubmit={signIn}>
      {#if sso}
        <Button size="lg" icon="shield" onclick={() => location.assign("/api/v1/auth/oidc/start")}>Continue with single sign-on</Button>
        <div class="local">Or use a local account</div>
      {/if}
      <TextField label={t("login-name")} bind:value={name} autocomplete="username" />
      <TextField label={t("login-password")} type="password" bind:value={password} autocomplete="current-password" />
      {#if error}<p class="error" role="alert">{error}</p>{/if}
      <div class="actions"><Button type="submit" variant="primary" size="lg" disabled={busy}>{t("login-submit")}</Button></div>
      {#if isLocalConsole}
        <div class="kiosk-hint">
          {#if lanUrl}<p>{t("login-kiosk-lan-hint", { url: lanUrl })}</p>{/if}
          <p>{t("login-kiosk-alt-f2-hint")}</p>
        </div>
      {/if}
    </form>
  </AuthCard>
{:else}
  <AuthCard title={t("login-code-title")} intro={t("login-code-intro", { server })}>
    <form onsubmit={sendCode}>
      <TextField label={t("login-code")} bind:value={code} autocomplete="one-time-code" />
      {#if error}<p class="error" role="alert">{error}</p>{/if}
      <div class="actions">
        <Button onclick={() => ((pending = ""), (code = ""), (error = ""))}>{t("login-back")}</Button>
        <Button type="submit" variant="primary" disabled={busy}>{t("login-code-submit")}</Button>
      </div>
    </form>
  </AuthCard>
{/if}

<style>
  form { display: flex; flex-direction: column; gap: var(--enz-space-7); }
  .local { text-align: center; color: var(--enz-text-muted); font-size: var(--enz-text-footnote); }
  .error { margin: 0; color: var(--enz-error); }
  .actions { display: flex; justify-content: flex-end; gap: var(--enz-space-4); margin-top: var(--enz-space-2); }
  .kiosk-hint { margin-top: var(--enz-space-2); padding-top: var(--enz-space-4); border-top: 1px solid var(--enz-border); color: var(--enz-text-muted); font-size: var(--enz-text-footnote); display: flex; flex-direction: column; gap: 4px; }
  .kiosk-hint p { margin: 0; }
</style>
