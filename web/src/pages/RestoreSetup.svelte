<script lang="ts">
  import { validate } from "../lib/ui/validation";
  import { setupCode } from "../lib/account/setup";
  // Setting the server up from a settings backup instead of a new account:
  // read the file, show what it holds, then restore.
  import { ApiFailure, api, type RestoreReport, type RestoreSummary } from "../lib/api/client";
  import { describe } from "../lib/errors";
  import { dateLocale, t } from "../lib/i18n";
  import { belongsElsewhere } from "../lib/storage/pools";
  import { AuthCard, Button, TextField } from "../lib/ui";

  let {
    code = $bindable(""),
    oncancel,
    onrestored,
    read = api.readBackup,
    restore = api.restoreBackup,
    preview,
  }: {
    code?: string;
    oncancel: () => void;
    onrestored: () => void;
    read?: typeof api.readBackup;
    restore?: typeof api.restoreBackup;
    preview?: { summary?: RestoreSummary; report?: RestoreReport };
  } = $props();

  let file = $state<File | null>(null);
  let passphrase = $state("");
  let data = "";
  // svelte-ignore state_referenced_locally
  let summary = $state<RestoreSummary | null>(preview?.summary ?? null);
  // svelte-ignore state_referenced_locally
  let report = $state<RestoreReport | null>(preview?.report ?? null);
  let errors = $state<{ code?: string; file?: string; passphrase?: string; form?: string }>({});
  let busy = $state(false);

  function pick(event: Event) {
    file = (event.currentTarget as HTMLInputElement).files?.[0] ?? null;
    summary = null;
    approve = [];
  }

  async function base64(f: File): Promise<string> {
    const bytes = new Uint8Array(await f.arrayBuffer());
    let binary = "";
    for (let i = 0; i < bytes.length; i += 0x8000) binary += String.fromCharCode(...bytes.subarray(i, i + 0x8000));
    return btoa(binary);
  }

  function fail(e: unknown) {
    const c = e instanceof ApiFailure ? e.code : "";
    const message = describe(e);
    if (c === "forbidden") errors = { code: message };
    else if (c === "backup-unreadable") errors = { passphrase: message };
    else errors = { form: message };
  }

  async function check(event: SubmitEvent) {
    event.preventDefault();
    errors = {};
    const token = setupCode(code);
    if (!token) { errors = { code: t("setup-code-length") }; return; }
    if (!file) {
      errors = { file: t("restore-pick-file") };
      return;
    }
    busy = true;
    try {
      data = await base64(file);
      approve = [];
      summary = await read(token, passphrase, data);
    } catch (e) {
      fail(e);
    } finally {
      busy = false;
    }
  }

  async function apply() {
    errors = {};
    busy = true;
    try {
      // Only pools this reviewed backup says wait for approval.
      const token = setupCode(code);
      if (!token) { errors = { code: t("setup-code-length") }; return; }
      report = await restore(token, passphrase, data, approve.filter((p) => otherSystem.includes(p)));
    } catch (e) {
      fail(e);
    } finally {
      busy = false;
    }
  }

  const when = (s: number) => new Date(s * 1000).toLocaleString(dateLocale(), { dateStyle: "medium", timeStyle: "short" });
  const list = (items: string[]) => (items.length ? items.join(", ") : t("restore-none"));
  const missingNow = $derived(summary ? summary.pools.filter((p) => summary!.poolStates?.[p] === "missing") : []);
  const otherSystem = $derived(summary ? summary.pools.filter((p) => summary!.poolStates?.[p] === "other-system") : []);
  const conflict = $derived(summary ? summary.pools.filter((p) => summary!.poolStates?.[p] === "conflict") : []);
  // Pools last used by another system (the old system disk) come back only
  // when the owner ticks them.
  let approve = $state<string[]>([]);
  const toggleApprove = (p: string) => (approve = approve.includes(p) ? approve.filter((x) => x !== p) : [...approve, p]);
  const closedState = (done: RestoreReport, pool: string) => done.system.locked?.find((l) => l.name === pool)?.state;
  function missingText(m: { name: string; why: string }): string {
    if (m.why === "array") return t("restore-array-again", { pool: m.name });
    if (m.why === "missing") return t("restore-pool-not-connected", { pool: m.name });
    if (m.why === "other-system") return t("restore-pool-not-approved", { pool: m.name });
    return t("restore-pool-failed", { pool: m.name, why: m.why });
  }
</script>

{#snippet facts(sum: RestoreSummary, done: RestoreReport | null)}
  <dl class="facts">
    <dt>{t("restore-accounts")}</dt><dd>{list(sum.accounts.map((a) => (a.role === "admin" ? t("restore-admin", { name: a.name }) : a.name)))}</dd>
    <dt>{t("restore-pools")}</dt>
    <dd>
      {#if sum.skippedSmartPools?.length}
        <strong role="alert">{t("smart-backup-skipped", { names: sum.skippedSmartPools.join(", ") })}</strong>
      {/if}
      {#each sum.smartPools ?? [] as name}
        <span class="pool">{name}<span class="state">{t("smart-restore-later")}</span></span>
      {/each}
      {#if sum.pools.length === 0 && !sum.smartPools?.length && !sum.skippedSmartPools?.length}{t("restore-none")}{/if}
      {#each sum.pools as pool (pool)}
        {@const state = done ? (done.system.pools.includes(pool) ? "restored" : (closedState(done, pool) ?? "skipped")) : (sum.poolStates?.[pool] ?? "")}
        <span class="pool">{pool}{#if state}<span class="state {state}">{t(`restore-pool-${state}`)}</span>{/if}</span>
      {/each}
    </dd>
    <dt>{t("restore-shares")}</dt><dd>{done && done.system.shares !== sum.shares.length ? done.system.shares : list(sum.shares)}</dd>
    <dt>{t("restore-apps")}</dt><dd>{!done ? list(sum.apps) : done.system.apps.length ? t("restore-apps-starting", { apps: done.system.apps.join(", ") }) : t("restore-none")}</dd>
    <dt>{t("restore-notifications")}</dt><dd>{list(sum.notifications)}</dd>
    <dt>{t("restore-ups")}</dt><dd>{t(`power-ups-mode-${sum.ups || "off"}`)}</dd>
  </dl>
{/snippet}

{#if report}
  <AuthCard title={t("restore-done-title")} intro={t("restore-done-intro")}>
    {#if summary}{@render facts(summary, report)}{/if}
    <div class="notes" role="status">
      <strong>{t("restore-needs-attention")}</strong>
      <ul>
        {#each report.system.locked ?? [] as l (l.name)}<li>{t(`restore-unlock-${l.state}`, { pool: l.name })}</li>{/each}
        {#each report.system.missing as m (m.name)}<li>{missingText(m)}</li>{/each}
        {#each report.system.appsWaiting ?? [] as app}<li>{app} · {t("restore-pool-skipped")}</li>{/each}
        {#each report.system.outside ?? [] as o (o.dataset)}<li>{belongsElsewhere(o.mountpoint) ? t("dataset-outside", { name: o.dataset, path: o.mountpoint }) : t("dataset-closed", { name: o.dataset })}</li>{/each}
        {#each report.system.notes as note (note)}<li>{note}</li>{/each}
        <li>{t("restore-pair-again")}</li>
      </ul>
    </div>
    <div class="actions"><Button variant="primary" autofocus onclick={onrestored}>{t("restore-sign-in")}</Button></div>
  </AuthCard>
{:else if summary}
  <AuthCard title={t("restore-check-title")} intro={t("restore-check-intro", { server: summary.server, date: when(summary.createdAt) })}>
    {@render facts(summary, null)}
    {#if otherSystem.length}
      <fieldset class="approve">
        <legend>{t("restore-approve-title")}</legend>
        <p>{t("restore-approve-hint")}</p>
        {#each otherSystem as pool (pool)}
          <label><input type="checkbox" checked={approve.includes(pool)} disabled={busy} onchange={() => toggleApprove(pool)} />{t("restore-approve-pool", { pool })}</label>
        {/each}
      </fieldset>
    {/if}
    {#if conflict.length}
      <div class="notes error" role="alert"><strong>{t("restore-pool-conflict-notice", { pools: conflict.join(", ") })}</strong></div>
    {/if}
    {#if missingNow.length}
      <div class="notes" role="status">
        <strong>{t("restore-disks-missing", { pools: missingNow.join(", ") })}</strong>
        <p>{t("restore-disks-missing-hint")}</p>
      </div>
    {/if}
    {#if errors.form}<p class="error" role="alert">{errors.form}</p>{/if}
    <div class="actions">
      <Button onclick={() => { summary = null; approve = []; }} disabled={busy}>{t("restore-back")}</Button>
      <Button variant="primary" onclick={apply} disabled={busy || conflict.length > 0}>{busy ? t("restore-restoring") : t("restore-apply")}</Button>
    </div>
  </AuthCard>
{:else}
  <AuthCard title={t("restore-title")} intro={t("restore-intro")}>
    <form use:validate={() => !passphrase || !code.trim()} onsubmit={check}>
      <TextField label={t("setup-code")} bind:value={code} inputmode="numeric" placeholder="0000-0000-0000" autocomplete="one-time-code" error={errors.code} />
      <label class="file">
        <span class="label">{t("restore-file")}</span>
        <span class="picker">
          <input type="file" accept=".enzimos-backup,application/octet-stream" onchange={pick} />
          <span class="choose">{t("restore-choose")}</span>
          <span class="name" class:empty={!file}>{file?.name ?? t("restore-no-file")}</span>
        </span>
        {#if errors.file}<span class="error">{errors.file}</span>{/if}
      </label>
      <TextField label={t("restore-passphrase")} type="password" bind:value={passphrase} autocomplete="off" error={errors.passphrase} />
      <p class="hint">{t("restore-connect-first")}</p>
      {#if errors.form}<p class="error" role="alert">{errors.form}</p>{/if}
      <div class="actions">
        <Button onclick={oncancel}>{t("restore-new-instead")}</Button>
        <Button type="submit" variant="primary" disabled={busy} invalid={!passphrase || !code.trim()}>{busy ? t("restore-reading") : t("restore-read")}</Button>
      </div>
    </form>
  </AuthCard>
{/if}

<style>
  form { display: flex; flex-direction: column; gap: var(--enz-space-7); }
  .file { display: flex; flex-direction: column; gap: var(--enz-space-3); }
  .label { font-size: var(--enz-text-footnote); font-weight: var(--enz-weight-medium); color: var(--enz-text-muted); }
  .picker { position: relative; display: flex; align-items: center; gap: var(--enz-space-4); min-width: 0; cursor: pointer; }
  .picker input { position: absolute; inset: 0; opacity: 0; cursor: pointer; }
  .picker:focus-within .choose { outline: 2px solid var(--enz-accent); outline-offset: 2px; }
  .choose { flex: none; padding: var(--enz-space-2) var(--enz-space-5); border: var(--enz-stroke-hairline) solid var(--enz-border); border-radius: var(--enz-shape-button); background: var(--enz-surface); font-weight: var(--enz-weight-medium); }
  .name { min-width: 0; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  .name.empty { color: var(--enz-text-muted); }
  .facts { display: grid; grid-template-columns: max-content 1fr; gap: var(--enz-space-3) var(--enz-space-6); margin: 0; }
  .facts dt { color: var(--enz-text-muted); }
  .facts dd { margin: 0; overflow-wrap: anywhere; }
  .notes { padding: var(--enz-space-5); border-radius: var(--enz-shape-row); background: var(--enz-warning-soft); color: var(--enz-text); }
  .notes p { margin: var(--enz-space-2) 0 0; color: var(--enz-text-muted); }
  .notes.error { background: var(--enz-danger-soft); }
  .pool { display: flex; align-items: baseline; gap: var(--enz-space-3); }
  .state { font-size: var(--enz-text-label); }
  .state.found, .state.restored { color: var(--enz-tone-success-fg); }
  .state.missing, .state.skipped, .state.locked, .state.needs-key { color: var(--enz-tone-warning-fg); }
  .state.array { color: var(--enz-text-muted); }
  .state.other-system { color: var(--enz-tone-warning-fg); }
  .state.imported { color: var(--enz-tone-success-fg); }
  .state.conflict { color: var(--enz-tone-error-fg); }
  .approve { display: flex; flex-direction: column; gap: var(--enz-space-3); margin: 0; padding: 0; border: 0; }
  .approve legend { padding: 0; font-weight: var(--enz-weight-semibold); }
  .approve p { margin: 0; color: var(--enz-text-muted); }
  .approve label { display: flex; align-items: center; gap: var(--enz-space-3); cursor: pointer; }
  .notes ul { margin: var(--enz-space-3) 0 0; padding-left: var(--enz-space-7); }
  .hint { margin: 0; color: var(--enz-text-muted); font-size: var(--enz-text-label); }
  .error { margin: 0; color: var(--enz-error); font-size: var(--enz-text-label); }
  .actions { display: flex; justify-content: flex-end; gap: var(--enz-space-4); margin-top: var(--enz-space-2); }
</style>
