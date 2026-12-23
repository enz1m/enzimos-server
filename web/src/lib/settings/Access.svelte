<script lang="ts">
  import { onMount } from "svelte";
  import { api, type ApiKey, type Provider } from "../api/client";
  import { describe } from "../errors";
  import { Badge, Button, Dialog, Row, Section, Select, TextField } from "../ui";

  let { admin }: { admin: boolean } = $props();
  let keys = $state<ApiKey[]>([]);
  let provider = $state<Provider | null>(null);
  let local = $state(false);
  let open = $state(false);
  let mode = $state<"create" | "show" | "revoke" | "configure" | "disable">("create");
  const titles = { create: "Create API key", show: "Save your API key", revoke: "Revoke API key?", configure: "Single sign-on", disable: "Disable single sign-on?" };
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
  const date = (seconds: number) => new Date(seconds * 1000).toLocaleDateString();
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
          if (i < 1) throw new Error("Enter a subject and account separated by a space.");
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

<Section title="Sign-in and automation">
  {#if local}
    {#if admin}
      <Row icon="shield" title="Single sign-on" subtitle={provider?.issuer ?? "Connect an OpenID Connect provider. Local sign-in stays available."}>
        {#snippet trailing()}
          {#if provider}
            <Badge tone="success">Enabled</Badge>
            <Button onclick={() => begin("disable")}>Disable</Button>
          {/if}
          <Button onclick={() => begin("configure")}>{provider ? "Configure" : "Connect provider"}</Button>
        {/snippet}
      </Row>
    {/if}
    <Row icon="key-round" title="Your API keys" subtitle="Give each automation its own expiring key. Revoke it when it’s no longer needed.">
      {#snippet trailing()}<Button onclick={() => begin("create")}>Create key</Button>{/snippet}
    </Row>
    {#each keys as key (key.id)}
      <Row icon="key-round" title={key.label} subtitle={(key.expires <= Date.now() / 1000 ? "Expired " : "Expires ") + date(key.expires) + " · " + (key.lastUsed ? "Last used " + date(key.lastUsed) : "Never used")}>
        {#snippet trailing()}
          <Badge tone={key.scope === "read" ? "neutral" : "warning"}>{key.scope === "read" ? "Read only" : "Admin"}</Badge>
          <Button onclick={() => begin("revoke", key)}>Revoke</Button>
        {/snippet}
      </Row>
    {/each}
  {:else}
    <Row icon="lock" title="Sign in locally to manage credentials" />
  {/if}
</Section>
<Dialog
  bind:open
  icon={mode === "configure" || mode === "disable" ? "shield" : "key-round"}
  facts={mode === "configure"
    ? [{ label: "Provider", value: form.issuer.replace(/^https?:\/\//, "") || "–" }, { label: "New accounts", value: form.autoCreate ? "Created automatically" : "Linked by you" }]
    : []}
  title={titles[mode]}
  dismissible={!busy && mode !== "show"}
>
  <div class="form">
    {#if mode === "create"}
      <TextField label="Key name" bind:value={label} placeholder="Backup monitor" />
      {#if admin}
        <div class="line">Access<Select label="Access" bind:value={scope} options={[{ value: "read", label: "Read only" }, { value: "admin", label: "Admin" }]} /></div>
      {/if}
      <p>{scope === "admin" ? "Can run destructive operations, including erasing disks, removing apps and changing network settings. Use only for trusted automation." : "Can read monitoring data within your account permissions. Cannot make changes."}</p>
      <div class="line">Expires in<Select label="Expires in" bind:value={days} options={["7","30","90","180","365"].map(value => ({ value, label: value + " days" }))} /></div>
    {:else if mode === "show"}
      <p>This key appears only once. Save it in your secret manager and use it as a bearer token.</p>
      <code>{token}</code>
    {:else if mode === "revoke"}
      <p>Requests using <strong>{selected?.label}</strong> will stop working immediately.</p>
    {:else if mode === "disable"}
      <p>Single sign-on sessions will end. Users with a local password can still sign in.</p>
    {:else}
      <p>In your provider, create a confidential client (authorization code, PKCE, RS256) with this callback address.</p>
      <code>{form.origin}/api/v1/auth/oidc/callback</code>
      <div class="pair">
        <TextField label="Issuer URL" placeholder="https://id.example.com" bind:value={form.issuer} />
        <TextField label="Dashboard origin" bind:value={form.origin} />
        <TextField label="Client ID" bind:value={form.clientId} />
        <TextField label="Client secret" type="password" autocomplete="new-password" bind:value={form.secret} />
        <TextField label="Scopes" bind:value={form.scopes} />
        <TextField label="ID token claim" bind:value={form.claim} />
        <TextField label="Member value" placeholder="server-users" bind:value={form.memberValue} />
        <TextField label="Admin value (optional)" placeholder="server-admins" bind:value={form.adminValue} />
      </div>
      <p>The claim must match a value exactly. Add the groups scope if your provider needs it. An empty role lets nobody in with it. If both match, the person becomes an admin.</p>
      <label>Account links · one provider subject and local username per line
        <textarea bind:value={linked} rows="2" placeholder="00f26721 anna"></textarea>
      </label>
      <label><input type="checkbox" bind:checked={form.autoCreate} /> Create accounts for new subjects with a matching role</label>
      <p>Saving ends existing single sign-on sessions. Local passwords are unchanged.</p>
    {/if}
    {#if error}<p role="alert">{error}</p>{/if}
  </div>
  {#snippet actions()}
    {#if mode === "show"}
      <Button variant="primary" onclick={() => open = false}>Done</Button>
    {:else}
      <Button disabled={busy} onclick={() => open = false}>Cancel</Button>
      <Button variant={mode === "revoke" || mode === "disable" ? "destructive" : "primary"} disabled={busy || (mode === "create" && !label.trim()) || (mode === "configure" && !valid)} onclick={save}>
        {mode === "create" ? "Create key" : mode === "revoke" ? "Revoke key" : mode === "disable" ? "Disable" : "Save provider"}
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
