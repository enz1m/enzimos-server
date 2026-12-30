<script lang="ts">
  import { dashboardUrls } from "../lib/account/setup";
  import { validate } from "../lib/ui/validation";
  import { onMount } from "svelte";
  import { api } from "../lib/api/client";
  import type { LoginResponse } from "../lib/api/generated/LoginResponse";
  import type { Session } from "../lib/api/generated/Session";
  import { describe } from "../lib/errors";
  import { t } from "../lib/i18n";
  import { AuthCard, Button, Dialog, Icon, TextField } from "../lib/ui";

  let { server, addresses = [], onsignedin, pendingToken = "", choosingToken = "", forgot = false }: {
    server: string;
    /** The numeric addresses, which only the server's own screen knows. */
    addresses?: string[];
    onsignedin: (session: Session) => void;
    pendingToken?: string;
    /** Starts at choosing an own password; for the demo page. */
    choosingToken?: string;
    forgot?: boolean;
  } = $props();
  let name = $state("");
  let password = $state("");
  let code = $state("");
  // svelte-ignore state_referenced_locally
  let pending = $state(pendingToken);
  /** Set after the one-time password from the server's screen. */
  // svelte-ignore state_referenced_locally
  let choosing = $state(choosingToken);
  let own = $state("");
  let repeated = $state("");
  // svelte-ignore state_referenced_locally
  let helping = $state(forgot);
  let wayBack = $state(true);
  let error = $state(new URLSearchParams(location.search).get("sso") === "failed"
    ? "Single sign-on failed. Try again or use your local account." : "");
  let sso = $state(false);
  onMount(() => {
    void api.signInOptions().then(v => { sso = v.enabled; wayBack = v.wayBack; }).catch(() => {});
  });
  let busy = $state(false);
  const isLocalConsole = typeof location !== "undefined" && (location.hostname === "127.0.0.1" || location.hostname === "localhost");
  const numbers = $derived(dashboardUrls("", addresses));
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

  function next(result: LoginResponse) {
    pending = choosing = "";
    if (result.status === "signedIn") onsignedin(result.session);
    else if (result.status === "newPassword") choosing = result.pendingToken;
    else pending = result.pendingToken;
  }

  function choose(event: SubmitEvent) {
    event.preventDefault();
    if (own !== repeated) {
      error = t("login-new-different");
      return;
    }
    run(async () => next(await api.loginNewPassword(choosing, own)));
  }

  function restart() {
    pending = choosing = code = own = repeated = error = "";
  }

  function signIn(event: SubmitEvent) {
    event.preventDefault();
    run(async () => {
      const result = await api.login(name.trim(), password);
      password = "";
      next(result);
    });
  }

  function sendCode(event: SubmitEvent) {
    event.preventDefault();
    run(async () => next(await api.loginCode(pending, code.trim())));
  }
</script>

{#if choosing}
  <AuthCard title={t("login-new-title")} intro={t("login-new-intro")}>
    <form use:validate={() => !own || !repeated} onsubmit={choose}>
      <TextField label={t("login-new-password")} type="password" bind:value={own} autocomplete="new-password" hint={t("login-new-hint")} />
      <TextField label={t("login-new-repeat")} type="password" bind:value={repeated} autocomplete="new-password" />
      {#if error}<p class="error" role="alert">{error}</p>{/if}
      <div class="actions">
        <Button onclick={restart}>{t("login-back")}</Button>
        <Button type="submit" variant="primary" disabled={busy} invalid={!own || !repeated}>{t("login-new-submit")}</Button>
      </div>
    </form>
  </AuthCard>
{:else if !pending}
  <AuthCard title={t("login-title", { server })}>
    <form use:validate={() => !name.trim() || !password} onsubmit={signIn}>
      {#if sso}
        <Button size="lg" icon="shield" onclick={() => location.assign("/api/v1/auth/oidc/start")}>{t("login-sso")}</Button>
        <div class="local">{t("login-local")}</div>
      {/if}
      <TextField label={t("login-name")} bind:value={name} autocomplete="username" />
      <TextField label={t("login-password")} type="password" bind:value={password} autocomplete="current-password" />
      {#if error}<p class="error" role="alert">{error}</p>{/if}
      <div class="actions ends">
        <button type="button" class="link" onclick={() => (helping = true)}>{t("login-forgot")}</button>
        <Button type="submit" variant="primary" size="lg" disabled={busy}>{t("login-submit")}</Button>
      </div>
      {#if isLocalConsole}
        <div class="kiosk-hint">
          {#if lanUrl}<p>{t("login-kiosk-lan-hint", { url: lanUrl })}</p>{/if}
          {#if numbers.length}<p>{t("login-kiosk-lan-number", { url: numbers.join(", ") })}</p>{/if}
          <p>{t("login-kiosk-keys-hint")}</p>
        </div>
      {/if}
    </form>
  </AuthCard>
{:else}
  <AuthCard title={t("login-code-title")} intro={t("login-code-intro", { server })}>
    <form use:validate={() => !code.trim()} onsubmit={sendCode}>
      <TextField label={t("login-code")} bind:value={code} autocomplete="one-time-code" />
      {#if error}<p class="error" role="alert">{error}</p>{/if}
      <div class="actions">
        <Button onclick={restart}>{t("login-back")}</Button>
        <Button type="submit" variant="primary" disabled={busy}>{t("login-code-submit")}</Button>
      </div>
    </form>
  </AuthCard>
{/if}

<Dialog bind:open={helping} icon="key-round" title={t("login-forgot")}>
  <div class="ways">
    <div><Icon name="users" size={18} /><span><b>{t("login-forgot-ask")}</b><small>{t("login-forgot-ask-how")}</small></span></div>
    {#if wayBack}<div><Icon name="monitor" size={18} /><span><b>{t("login-forgot-only")}</b><small>{t("login-forgot-only-how")}</small></span></div>{/if}
  </div>
  {#if wayBack}<p class="fine">{t("login-forgot-note")}</p>{/if}
  {#snippet actions()}<Button variant="primary" onclick={() => (helping = false)}>{t("login-forgot-close")}</Button>{/snippet}
</Dialog>

<style>
  form { display: flex; flex-direction: column; gap: var(--enz-space-7); }
  .local { text-align: center; color: var(--enz-text-muted); font-size: var(--enz-text-footnote); }
  .error { margin: 0; color: var(--enz-error); }
  .actions { display: flex; justify-content: flex-end; gap: var(--enz-space-4); margin-top: var(--enz-space-2); }
  .ends { align-items: center; justify-content: space-between; }
  .link { padding: 0; border: 0; background: none; color: var(--enz-accent); font: inherit; font-size: var(--enz-text-footnote); text-align: start; cursor: pointer; }
  .ways { display: flex; flex-direction: column; gap: var(--enz-space-7); padding-top: var(--enz-space-4); text-align: start; color: var(--enz-text); }
  .ways > div { display: flex; gap: var(--enz-space-6); }
  .ways span { display: flex; flex-direction: column; gap: 2px; }
  .ways b { font-weight: var(--enz-weight-semibold); }
  .ways small { font-size: var(--enz-text-footnote); color: var(--enz-text-muted); }
  .ways :global(.icon) { flex: none; margin-top: 1px; color: var(--enz-text-muted); }
  .fine { margin: var(--enz-space-7) 0 0; font-size: var(--enz-text-footnote); color: var(--enz-text-muted); }
  .kiosk-hint { margin-top: var(--enz-space-2); padding-top: var(--enz-space-4); border-top: 1px solid var(--enz-border); color: var(--enz-text-muted); font-size: var(--enz-text-footnote); display: flex; flex-direction: column; gap: 4px; }
  .kiosk-hint p { margin: 0; }
</style>
