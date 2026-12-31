<script lang="ts">
  import { onMount } from "svelte";
  import { api } from "../api/client";
  import { describe } from "../errors";
  import { t } from "../i18n";
  import { Badge, Button, Dialog, Row, Section, Select, SelectField } from "../ui";

  type Key = { user: string; login: string; fingerprint: string };
  type Status = { enabled: boolean; active: boolean; host: string; keys: Key[]; users: string[]; interface: string; interfaces: string[] };
  let status = $state<Status>();
  let network = $state("");
  let open = $state(false);
  let busy = $state(false);
  let error = $state("");
  let user = $state("");
  let key = $state("");
  let removal = $state<Key>();
  let file = $state<HTMLInputElement>();

  async function change(action: string, params = {}) {
    if (busy) return;
    busy = true;
    error = "";
    try {
      status = await api.ssh<Status>(action, params);
      network = status.interface;
      open = false;
      key = "";
    } catch (e) {
      error = describe(e);
      if (action !== "list") status = await api.ssh<Status>("list").catch(() => status);
    } finally { busy = false; }
  }
  onMount(() => { void change("list"); });
  function edit(entry?: Key) {
    user = entry?.user ?? status?.users[0] ?? "";
    key = error = "";
    removal = entry;
    open = true;
  }
  async function upload() {
    if (!file) return;
    const input = file.files?.[0];
    file.value = "";
    if (!input) return;
    key = "";
    error = "";
    if (input.size > 8192) { error = t("ssh-invalid"); return; }
    try { key = await input.text(); } catch { error = t("ssh-invalid"); }
  }
  const valid = $derived(/^(ssh-ed25519|ssh-mldsa44-ed25519|ssh-rsa|ecdsa-sha2-nistp(256|384|521))[ \t]+[A-Za-z0-9+/=]+([ \t]+[^\r\n]*)?$/.test(key.trim()));
</script>

<Section title={t("ssh-title")} description={t("ssh-help")}>
  {#snippet actions()}
    <Button icon="plus" disabled={busy || !status} onclick={() => edit()}>{t("ssh-add")}</Button>
  {/snippet}
  {#if status}
    {@const shown = status}
    <Row icon="shield" title={t("ssh-listener")} subtitle={t(shown.keys.length ? "ssh-policy" : "ssh-no-keys")}>
      {#snippet trailing()}
        <Badge tone={shown.active ? "success" : shown.enabled ? "warning" : "neutral"}>{t(shown.active ? "ssh-on" : shown.enabled ? "ssh-unavailable" : "ssh-off")}</Badge>
        <Button disabled={busy || !shown.keys.length} onclick={() => change("configure", {enabled: !status?.enabled, interface: network})}>
          {t(shown.enabled ? "ssh-disable" : "ssh-enable")}
        </Button>
      {/snippet}
    </Row>
    <Row icon="globe" title={t("ssh-interface")} subtitle={t("ssh-interface-hint")}>
      {#snippet trailing()}
        <Select label={t("ssh-interface")} bind:value={network} disabled={busy}
          options={[{value:"", label:t("ssh-any")}, ...Array.from(new Set([...shown.interfaces, shown.interface].filter(Boolean))).map(value => ({value, label:value}))]}/>
        {#if shown.enabled && (network !== shown.interface || !shown.active)}
          <Button disabled={busy} onclick={() => change("configure", {enabled:true, interface:network})}>{t("ssh-apply")}</Button>
        {/if}
      {/snippet}
    </Row>
    <Row icon="server" title={t("ssh-host")} subtitle={shown.host} detail={t("ssh-verify")} />
    {#each shown.keys as entry (entry.fingerprint)}
      <Row icon="key-round" title={entry.user} subtitle={entry.fingerprint} detail={t("ssh-login", {login:entry.login})}>
        {#snippet trailing()}<Button disabled={busy} onclick={() => edit(entry)}>{t("ssh-remove")}</Button>{/snippet}
      </Row>
    {/each}
  {:else if !busy}
    <Row icon="triangle-alert" title={t("ssh-title")} subtitle={error}>
      {#snippet trailing()}<Button onclick={() => change("list")}>{t("ssh-refresh")}</Button>{/snippet}
    </Row>
  {/if}
  {#if status && error && !open}<p role="alert">{error}</p>{/if}
</Section>
<Dialog bind:open icon="key-round" title={t(removal ? "ssh-remove" : "ssh-add")} dismissible={!busy}>
  {#if removal}
    <p>{t("ssh-revoke", {user})}</p><code>{removal.fingerprint}</code>
  {:else}
    <SelectField label={t("ssh-user")} bind:value={user} options={(status?.users ?? []).map(value => ({value, label:value}))}/>
    <label>{t("ssh-public")}<textarea data-need={!valid ? t("ssh-formats") : undefined} rows="4" bind:value={key} oninput={() => error = ""} maxlength="8192" autocomplete="off" spellcheck="false" placeholder="ssh-ed25519 …"></textarea></label>
    <input hidden type="file" accept=".pub,text/plain" bind:this={file} onchange={upload} />
    <Button icon="upload" onclick={() => file?.click()}>{t("ssh-upload")}</Button>
    {#if key && !valid}<p role="alert">{t("ssh-invalid")}</p>{/if}
    <p>{t("ssh-formats")}</p>
  {/if}
  {#if error}<p role="alert">{error}</p>{/if}
  {#snippet actions()}
    <Button disabled={busy} onclick={() => open = false}>{t("cancel")}</Button>
    {#if removal}
      <Button variant="destructive" disabled={busy} onclick={() => change("remove", {fingerprint:removal?.fingerprint})}>{t("ssh-remove")}</Button>
    {:else}
      <Button variant="primary" disabled={busy} invalid={!valid || !user} onclick={() => change("add", {user,key:key.trim()})}>{t("ssh-add")}</Button>
    {/if}
  {/snippet}
</Dialog>
<style>
  label { display:grid; margin:var(--enz-space-6) 0; gap:var(--enz-space-2); color:var(--enz-text-muted); }
  textarea { font:inherit; resize:vertical; border:1px solid var(--enz-field-border); background:var(--enz-field); color:var(--enz-text); border-radius:var(--enz-shape-field); padding:var(--enz-space-4); }
  p, label { font-size:var(--enz-text-footnote); }
  p[role="alert"] { color:var(--enz-error); }
  code { overflow-wrap:anywhere; }
</style>
