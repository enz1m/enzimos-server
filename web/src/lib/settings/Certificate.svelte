<script lang="ts">
  import { onMount } from "svelte";
  import { api, type DashboardCertificate } from "../api/client";
  import { describe } from "../errors";
  import { Badge, Button, Dialog, Row, Section, Select, TextField } from "../ui";

  let status = $state<DashboardCertificate>();
  let open = $state(false);
  let disable = $state(false);
  let saving = $state(false);
  let error = $state("");
  let domain = $state("");
  let email = $state("");
  let method = $state("cloudflare");
  let secret = $state("");
  let nameserver = $state("");
  let keyName = $state("");
  let reuse = $state(false);
  let wildcard = $state(false);
  let ddns = $state(false);
  let accepted = $state(false);
  const methods = $derived([
    { value: "cloudflare", label: "Cloudflare DNS" },
    { value: "rfc2136", label: "Dynamic DNS (RFC 2136)" },
    ...(status?.http ? [{ value: "http", label: "HTTP on port 80" }] : []),
  ]);
  const pending = $derived(status?.busy || (status?.domain && !status.failed && (status.active !== status.domain || (status.wildcard && !status.wildcardActive))));
  const ready = $derived(accepted && domain.trim() && email.trim() && (method === "http" || secret.trim()) &&
    (method !== "rfc2136" || (nameserver.trim() && keyName.trim())));

  async function refresh() {
    try {
      status = await api.certificate();
    } catch {
      status = undefined;
    }
  }
  onMount(() => {
    void refresh();
    const timer = setInterval(() => { if (!saving && !open) void refresh(); }, 10000);
    return () => clearInterval(timer);
  });
  $effect(() => { if (!open) secret = ""; });

  function configure(remove: boolean) {
    disable = remove;
    domain = status?.domain ?? "";
    method = methods.find(m => m.value === status?.method)?.value ?? "cloudflare";
    email = secret = nameserver = keyName = error = "";
    reuse = !!status?.domain && method !== "http";
    wildcard = !!status?.wildcard;
    ddns = !!status?.ddns;
    accepted = false;
    open = true;
  }
  async function save() {
    saving = true;
    error = "";
    try {
      await api.setCertificate(disable ? null : reuse ? { domain, method, wildcard, ddns } : {
        domain: domain.trim().toLowerCase(), email: email.trim(), method,
        secret: method === "http" ? "" : secret.trim(),
        nameserver: method === "rfc2136" ? nameserver.trim() : "",
        keyName: method === "rfc2136" ? keyName.trim() : "",
        acceptTerms: accepted, wildcard: method !== "http" && wildcard, ddns: method !== "http" && ddns,
      });
      open = false;
      await refresh();
    } catch (e) {
      error = describe(e);
    } finally {
      secret = "";
      saving = false;
    }
  }
</script>

{#if status}
  <Section title="Dashboard certificate" description="Use a domain you own for trusted HTTPS. Your private address and paired devices keep working.">
    <Row icon="shield" title={status.active ?? "Private certificate"}
      subtitle={status.active && status.expires ? "Let’s Encrypt · Renews automatically · Expires " + new Date(status.expires * 1000).toLocaleDateString() : "Trust the server’s private CA on each browser or set up a public certificate."}>
      {#snippet trailing()}
        {#if status!.active}<Badge tone="success">Trusted</Badge>{/if}
        <Button disabled={status!.busy} onclick={() => configure(false)}>{status!.domain ? "Change" : "Set up"}</Button>
      {/snippet}
    </Row>
    {#if status.domain}
      <Row icon="globe" title={pending ? "Verifying " + status.domain : status.failed ? "Could not verify " + status.domain : "Domain verification"}
        subtitle={status.failed ? "Check DNS or port 80. Next retry " + new Date(status.nextRetry * 1000).toLocaleString() : methods.find(m => m.value === status?.method)?.label}>
        {#snippet trailing()}<Button disabled={status!.busy} onclick={() => configure(true)}>Use private CA</Button>{/snippet}
      </Row>
      {#if status.wildcard}
        <Row icon="globe" title={"*." + status.domain} subtitle={status.wildcardActive ? "Wildcard ready. Publish individual apps in Network." : "Waiting for wildcard verification."} />
      {/if}
      {#if status.ddns}
        <Row icon="network" title="Dynamic DNS" subtitle={status.dns.failed ? "Update failed. Retrying automatically." : status.dns.address ?? "Checking external IPv4 address…"}
          detail={status.dns.checked ? "Last checked " + new Date(status.dns.checked * 1000).toLocaleString() : undefined} />
      {/if}
    {/if}
  </Section>
{/if}

<Dialog bind:open title={disable ? "Use the private CA?" : "Trusted HTTPS"} dismissible={!saving}>
  <div class="form">
    {#if disable}
      <p>Stop renewal and dynamic DNS, withdraw public apps and remove the saved DNS credentials. Open the dashboard at its local address before switching. Browsers may warn at the public address.</p>
    {:else}
      <p>Let’s Encrypt publishes the domain in public certificate logs. This setting does not open ports or change firewall rules.</p>
      {#if status?.domain && status.method !== "http"}
        <label><input type="checkbox" bind:checked={reuse} onchange={() => { domain = status?.domain ?? ""; method = status?.method ?? "cloudflare"; secret = ""; }} /> Use saved DNS credentials for {status.domain}</label>
      {/if}
      {#if !reuse}
      <TextField label="Dashboard domain" placeholder="home.example.com" bind:value={domain} />
      <TextField label="Account email" type="email" placeholder="owner@example.com" bind:value={email} />
      <div class="method">Verify ownership<Select label="Verification method" options={methods} bind:value={method} onchange={() => secret = ""} /></div>
      {#if method === "cloudflare"}
        <TextField label="Cloudflare API token" type="password" autocomplete="new-password" bind:value={secret}
          hint="Allow Zone Read and DNS Edit for this zone only. Credentials are encrypted on this server." />
      {:else if method === "rfc2136"}
        <TextField label="DNS update server" placeholder="ns.example.com:53" bind:value={nameserver} />
        <TextField label="TSIG key name" placeholder="acme.example.com." bind:value={keyName} />
        <TextField label="TSIG secret" type="password" autocomplete="new-password" bind:value={secret}
          hint="Allow the challenge TXT record and, for dynamic DNS only, the dashboard A record. Use HMAC-SHA256." />
      {:else}
        <p>Public DNS must point to this server. Port 80 must already reach the HTTP redirect listener.</p>
      {/if}
      {/if}
      {#if method !== "http"}
        <label><input type="checkbox" bind:checked={wildcard} /> Include a wildcard for app subdomains</label>
        <label><input type="checkbox" bind:checked={ddns} /> Update this domain’s IPv4 address automatically</label>
        {#if ddns}<p>Checks ipify every five minutes and replaces the dashboard A record. Use a dedicated hostname with a single A record. Stopping updates leaves the last record in place.</p>{/if}
      {/if}
      {#if !reuse}<label><input type="checkbox" bind:checked={accepted} /> I accept the <a href="https://letsencrypt.org/repository/" target="_blank" rel="noreferrer">Let’s Encrypt subscriber agreement</a>.</label>{/if}
    {/if}
    {#if error}<p class="error" role="alert">{error}</p>{/if}
  </div>
  {#snippet actions()}
    <Button disabled={saving} onclick={() => open = false}>Cancel</Button>
    <Button variant={disable ? "destructive" : "primary"} disabled={saving || (!disable && !reuse && !ready)} onclick={save}>
      {disable ? "Use private CA" : reuse ? "Save DNS options" : "Request certificate"}
    </Button>
  {/snippet}
</Dialog>

<style>
  .form { display: grid; gap: var(--enz-space-6); }
  .method { display: flex; align-items: center; justify-content: space-between; flex-wrap: wrap; }
  p { color: var(--enz-text-muted); margin: 0; }
  .error { color: var(--enz-error); }
  a { color: inherit; }
  input { vertical-align: middle; }
</style>
