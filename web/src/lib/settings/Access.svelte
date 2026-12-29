<script lang="ts">
  import { onMount } from "svelte";
  import { api, type ApiKey, type Provider } from "../api/client";
  import { describe } from "../errors";
  import { dateLocale, t } from "../i18n";
  import { Badge, Button, Dialog, Row, Section, Select, TextField } from "../ui";

  let { admin }: { admin: boolean } = $props();
  let keys = $state<ApiKey[]>([]);
  let provider = $state<Provider | null>(null);
  let local = $state(false);
  let open = $state(false);
  let mode = $state<"create" | "show" | "revoke" | "configure" | "disable">("create");
  const titles = { create: t("access-keys-create-title"), show: t("access-keys-show-title"), revoke: t("access-keys-revoke-title"), configure: t("access-keys-sso"), disable: t("access-keys-off-title") };
  let busy = $state(false);
  let error = $state("");
  let label = $state("");
  let scope = $state("read");
  let days = $state("90");
  let token = $state("");
  let selected = $state<ApiKey>();
  const empty = (): Provider => ({
    issuer: "", origin: location.origin, clientId: "", secret: "", scopes: "openid profile email",
    claim: "groups", adminValue: "", memberValue: "", autoCreate: false, links: [],
  });
  let form = $state<Provider>(empty());
  let linked = $state("");
  const date = (seconds: number) => new Date(seconds * 1000).toLocaleDateString(dateLocale());
  const valid = $derived(form.issuer && form.origin && form.clientId && form.secret && form.claim &&
    (form.memberValue || form.adminValue) && (linked.trim() || form.autoCreate));

  onMount(() => {
    void api.keys().then(v => { keys = v; local = true; }).catch(() => {});
    if (admin) void api.oidc().then(v => provider = v).catch(() => {});
  });
  $effect(() => {
    if (!open) { token = ""; form.secret = ""; }
  });
  function begin(next: typeof mode, key?: ApiKey) {
    mode = next;
    error = label = token = "";
    selected = key;
    days = "90";
    scope = "read";
    form = provider ? $state.snapshot(provider) : empty();
    linked = form.links.map(v => v.subject + " " + v.account).join("\n");
    open = true;
  }
  async function save() {
    busy = true;
    error = "";
    try {
      if (mode === "create") {
        token = (await api.createKey(label.trim(), scope, Number(days))).token;
        mode = "show";
        keys = await api.keys();
      } else if (mode === "revoke" && selected) {
        await api.revokeKey(selected.id);
        keys = keys.filter(k => k.id !== selected?.id);
        open = false;
      } else {
        const links = linked.trim().split("\n").filter(l => l.trim()).map(line => {
          const i = line.trim().lastIndexOf(" ");
          if (i < 1) throw new Error(t("access-keys-link-invalid"));
          return { subject: line.trim().slice(0, i), account: line.trim().slice(i + 1) };
        });
        await api.saveOidc(mode === "disable" ? null : { ...form, links });
        provider = await api.oidc();
        open = false;
      }
    } catch (e) {
      error = describe(e);
    } finally {
      form.secret = "";
      busy = false;
    }
  }
</script>

<Section title={t("access-keys-title")}>
  {#if local}
    {#if admin}
      <Row icon="shield" title={t("access-keys-sso")} subtitle={provider?.issuer ?? t("access-keys-sso-hint")}>
        {#snippet trailing()}
          {#if provider}
            <Badge tone="success">{t("access-keys-on")}</Badge>
            <Button onclick={() => begin("disable")}>{t("settings-disable")}</Button>
          {/if}
          <Button onclick={() => begin("configure")}>{provider ? t("settings-configure") : t("access-keys-connect")}</Button>
        {/snippet}
      </Row>
    {/if}
    <Row icon="key-round" title={t("access-keys-keys")} subtitle={t("access-keys-keys-hint")}>
      {#snippet trailing()}<Button onclick={() => begin("create")}>{t("access-keys-create")}</Button>{/snippet}
    </Row>
    {#each keys as key (key.id)}
      <Row icon="key-round" title={key.label} subtitle={t(key.expires <= Date.now() / 1000 ? "access-keys-expired" : "access-keys-expires", { date: date(key.expires) }) + " · " + (key.lastUsed ? t("access-keys-used", { date: date(key.lastUsed) }) : t("access-keys-unused"))}>
        {#snippet trailing()}
          <Badge tone={key.scope === "read" ? "neutral" : "warning"}>{key.scope === "read" ? t("share-read-only") : t("access-keys-admin")}</Badge>
          <Button onclick={() => begin("revoke", key)}>{t("access-keys-revoke")}</Button>
        {/snippet}
      </Row>
    {/each}
  {:else}
    <Row icon="lock" title={t("access-keys-local")} />
  {/if}
</Section>
<Dialog
  bind:open
  icon={mode === "configure" || mode === "disable" ? "shield" : "key-round"}
  facts={mode === "configure"
    ? [{ label: t("access-keys-provider"), value: form.issuer.replace(/^https?:\/\//, "") || "–" }, { label: t("access-keys-accounts"), value: form.autoCreate ? t("access-keys-accounts-auto") : t("access-keys-accounts-linked") }]
    : []}
  title={titles[mode]}
  dismissible={!busy && mode !== "show"}
>
  <div class="form">
    {#if mode === "create"}
      <TextField label={t("access-keys-key-name")} bind:value={label} placeholder={t("access-keys-key-name-example")} />
      {#if admin}
        <div class="line">{t("ops-access")}<Select label={t("ops-access")} bind:value={scope} options={[{ value: "read", label: t("share-read-only") }, { value: "admin", label: t("access-keys-admin") }]} /></div>
      {/if}
      <p>{scope === "admin" ? t("access-keys-scope-admin") : t("access-keys-scope-read")}</p>
      <div class="line">{t("access-keys-expires-in")}<Select label={t("access-keys-expires-in")} bind:value={days} options={["7","30","90","180","365"].map(value => ({ value, label: t("access-keys-days", { count: Number(value) }) }))} /></div>
    {:else if mode === "show"}
      <p>{t("access-keys-key-once")}</p>
      <code>{token}</code>
    {:else if mode === "revoke"}
      <p>{t("access-keys-revoke-body", { name: selected?.label ?? "" })}</p>
    {:else if mode === "disable"}
      <p>{t("access-keys-off-body")}</p>
    {:else}
      <p>{t("access-keys-callback")}</p>
      <code>{form.origin}/api/v1/auth/oidc/callback</code>
      <div class="pair">
        <TextField label={t("access-keys-issuer")} placeholder="https://id.example.com" need={!form.issuer.trim()} bind:value={form.issuer} />
        <TextField label={t("access-keys-origin")} need={!form.origin.trim()} bind:value={form.origin} />
        <TextField label={t("access-keys-client-id")} need={!form.clientId.trim()} bind:value={form.clientId} />
        <TextField label={t("access-keys-client-secret")} type="password" autocomplete="new-password" need={!form.secret.trim()} bind:value={form.secret} />
        <TextField label={t("access-keys-scopes")} bind:value={form.scopes} />
        <TextField label={t("access-keys-claim")} need={!form.claim.trim()} bind:value={form.claim} />
        <TextField label={t("access-keys-member-value")} placeholder="server-users" need={!form.memberValue && !form.adminValue} bind:value={form.memberValue} />
        <TextField label={t("access-keys-admin-value")} placeholder="server-admins" bind:value={form.adminValue} />
      </div>
      <p>{t("access-keys-claim-hint")}</p>
      <label>{t("access-keys-links")}
        <textarea bind:value={linked} rows="2" placeholder="00f26721 anna"></textarea>
      </label>
      <label><input type="checkbox" bind:checked={form.autoCreate} /> {t("access-keys-auto-create")}</label>
      <p>{t("access-keys-save-hint")}</p>
    {/if}
    {#if error}<p role="alert">{error}</p>{/if}
  </div>
  {#snippet actions()}
    {#if mode === "show"}
      <Button variant="primary" onclick={() => open = false}>{t("done")}</Button>
    {:else}
      <Button disabled={busy} onclick={() => open = false}>{t("cancel")}</Button>
      <Button variant={mode === "revoke" || mode === "disable" ? "destructive" : "primary"} disabled={busy} invalid={(mode === "create" && !label.trim()) || (mode === "configure" && !valid)} onclick={save}>
        {mode === "create" ? t("access-keys-create") : mode === "revoke" ? t("access-keys-revoke-confirm") : mode === "disable" ? t("settings-disable") : t("access-keys-save")}
      </Button>
    {/if}
  {/snippet}
</Dialog>
<style>
  .form, .pair { display: grid; gap: var(--enz-space-5); min-width: 0; }
  .pair { grid-template-columns: repeat(2, minmax(0,1fr)); }
  .line { display: flex; justify-content: space-between; align-items: center; }
  code, textarea { background: var(--enz-field); color: var(--enz-text); padding: var(--enz-space-5); border: 1px solid var(--enz-border); border-radius: var(--enz-shape-field); overflow-wrap: anywhere; }
  code { user-select: all; }
  textarea { display: block; width: 100%; margin-top: var(--enz-space-2); resize: vertical; font: inherit; }
  p, label { color: var(--enz-text-muted); font-size: var(--enz-text-footnote); margin: 0; }
  p[role="alert"] { color: var(--enz-error); }
  @media(max-width: 570px) { .pair { grid-template-columns: minmax(0,1fr); } }
</style>
