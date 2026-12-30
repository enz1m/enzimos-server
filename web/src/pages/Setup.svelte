<script lang="ts">
  import { validate } from "../lib/ui/validation";
  import LoadError from "../lib/LoadError.svelte";
  import { USER_NAME } from "../lib/account/users";
  import { setupCode, watchConsoleSetup } from "../lib/account/setup";
  import ZonePicker from "../lib/settings/ZonePicker.svelte";
  import FirstUpdate from "./FirstUpdate.svelte";
  import { ApiFailure, api, setCsrfToken, type RestoreReport, type RestoreSummary } from "../lib/api/client";
  import type { Session } from "../lib/api/generated/Session";
  import { describe } from "../lib/errors";
  import { t } from "../lib/i18n";
  import { browserTimeZones, suggestedTimeZone } from "../lib/timezones";
  import { AuthCard, Button, TextField } from "../lib/ui";

  let {
    code: initialCode = "",
    urls = [],
    onsignedin,
    onrestored = () => {},
    restoring = false,
    restorePreview,
  }: {
    code?: string;
    urls?: string[];
    onsignedin: (session: Session) => void;
    onrestored?: () => void;
    restoring?: boolean;
    restorePreview?: { summary?: RestoreSummary; report?: RestoreReport };
  } = $props();
  // svelte-ignore state_referenced_locally
  let restore = $state(restoring);
  // The console's code only prefills the field; typing replaces it.
  // svelte-ignore state_referenced_locally
  let code = $state(initialCode);
  let name = $state("admin");
  let password = $state("");
  let confirm = $state("");
  let timeZone = $state(suggestedTimeZone());
  const zones = browserTimeZones();
  let errors = $state<{ code?: string; name?: string; password?: string; confirm?: string; form?: string }>({});
  let busy = $state(false);
  let created = $state<Session | null>(null);
  // A restore that didn't finish holds off a fresh setup until it is
  // restored again or discarded.
  let interrupted = $state(false);

  $effect(() => {
    if (initialCode && !created && !busy && !restore) return watchConsoleSetup(api.health, onrestored);
  });

  async function discard() {
    busy = true;
    try {
      const token = setupCode(code);
      if (!token) { errors = { code: t("setup-code-length") }; return; }
      await api.abandonRestore(token);
      interrupted = false;
      errors = { form: t("setup-restore-discarded") };
    } catch (e) {
      errors = { form: describe(e) };
    } finally {
      busy = false;
    }
  }

  async function submit(event: SubmitEvent) {
    event.preventDefault();
    errors = {};
    const token = setupCode(code);
    if (!token) errors.code = t("setup-code-length");
    if (!USER_NAME.test(name.trim())) errors.name = t("setup-name-hint");
    if (Array.from(password).length < 12) errors.password = t("error-password-too-short");
    if (password !== confirm) errors.confirm = t("setup-passwords-differ");
    if (!token || Object.keys(errors).length) return;
    busy = true;
    try {
      const result = await api.setup(token, name.trim(), password, timeZone || undefined);
      if (result.status === "signedIn") {
        password = confirm = code = "";
        setCsrfToken(result.session.csrfToken);
        created = result.session;
      }
    } catch (e) {
      // Field problems show under their field; the rest above the actions.
      const code = e instanceof ApiFailure ? e.code : "";
      const message = describe(e);
      if (code === "password-too-short") errors = { password: message };
      else if (code === "invalid-name" || code === "name-reserved") errors = { name: message };
      else if (code === "forbidden") errors = { code: message };
      else errors = { form: message };
      interrupted = code === "restore-interrupted";
    } finally {
      busy = false;
    }
  }
</script>

{#if created}
  <FirstUpdate finish={() => created && onsignedin(created)} />
{:else if restore}
  {#await import("./RestoreSetup.svelte")}
    <p role="status">{t("loading")}</p>
  {:then { default: RestoreSetup }}
    <RestoreSetup bind:code oncancel={() => (restore = false)} {onrestored} preview={restorePreview} />
  {:catch}
    <LoadError />
  {/await}
{:else}
<AuthCard title={t("setup-title")} intro={urls.length ? t("setup-console-intro") : t("setup-intro")} dense>
  {#if urls.length}
    <ul class="urls">{#each urls as url (url)}<li>{url}</li>{/each}</ul>
  {/if}
  <form use:validate={() => !setupCode(code) || !USER_NAME.test(name.trim()) || Array.from(password).length < 12 || !confirm || password !== confirm} onsubmit={submit}>
    <TextField label={t("setup-code")} need={!setupCode(code) && t("setup-code-length")} bind:value={code} inputmode="numeric" placeholder="0000-0000-0000" autocomplete="one-time-code" error={errors.code} />
    <TextField label={t("setup-name")} need={!USER_NAME.test(name.trim()) && t("setup-name-hint")} bind:value={name} autocomplete="username" hint={t("setup-name-hint")} error={errors.name} />
    <TextField label={t("setup-password")} type="password" need={Array.from(password).length < 12 && t("error-password-too-short")} bind:value={password} autocomplete="new-password" hint={t("setup-password-hint")} error={errors.password} />
    <TextField label={t("setup-password-confirm")} type="password" need={(!confirm || password !== confirm) && t("setup-passwords-differ")} bind:value={confirm} autocomplete="new-password" error={errors.confirm} />
    <div class="zone">
      <span>{t("setup-time-zone")}</span>
      <ZonePicker bind:value={timeZone} available={zones} />
      <small>{t(timeZone ? "setup-time-zone-hint" : "setup-time-zone-none")}</small>
    </div>
    {#if errors.form}<p class="error" role="alert">{errors.form}</p>{/if}
    <div class="actions">
      {#if interrupted}
        <Button onclick={() => (restore = true)} disabled={busy}>{t("setup-restore-again")}</Button>
        <Button variant="destructive" onclick={discard} disabled={busy}>{t("setup-restore-discard")}</Button>
      {:else}
        <Button type="submit" variant="primary" disabled={busy}>{t("setup-submit")}</Button>
      {/if}
    </div>
  </form>
  <p class="restore">{t("setup-restore-question")} <button type="button" class="link" onclick={() => (restore = true)}>{t("setup-restore")}</button></p>
</AuthCard>
{/if}

<style>
  form { display: flex; flex-direction: column; gap: var(--enz-space-7); }
  .urls { display: flex; flex-wrap: wrap; gap: var(--enz-space-2) var(--enz-space-7); margin: calc(-1 * var(--enz-space-4)) 0 0; padding: 0; list-style: none; font-weight: var(--enz-weight-semibold); overflow-wrap: anywhere; }
  .zone { display: flex; flex-direction: column; gap: var(--enz-space-2); color: var(--enz-text-muted); font-size: var(--enz-text-footnote); }
  .zone > span { font-weight: var(--enz-weight-medium); }
  .zone > small { font-size: inherit; }
  .error { margin: 0; color: var(--enz-error); }
  .restore { margin: var(--enz-space-4) 0 0; padding-top: var(--enz-space-6); border-top: var(--enz-stroke-hairline) solid var(--enz-border); color: var(--enz-text-muted); text-align: center; }
  .link { padding: 0; border: 0; background: none; color: var(--enz-accent); font: inherit; cursor: pointer; }
  .link:hover { text-decoration: underline; }
  .actions { display: flex; justify-content: flex-end; gap: var(--enz-space-4); margin-top: var(--enz-space-2); }
</style>
