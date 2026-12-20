<script lang="ts">
  import { t } from "../i18n";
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
  let ddnsSecret = $state("");
  let reuse = $state(false);
  let wildcard = $state(false);
  let ddns = $state(false);
  let accepted = $state(false);
  const methods = $derived([
    { value: "cloudflare", label: "Cloudflare DNS" },
    { value: "duckdns", label: "DuckDNS" },
    { value: "porkbun", label: "Porkbun DNS" },
    { value: "namecheap", label: "Namecheap DNS" },
    { value: "rfc2136", label: t("ui-certificate-dynamic-dns-rfc-2136") },
    ...(status?.http ? [{ value: "http", label: t("ui-certificate-http-on-port-80") }] : []),
  ]);
  const pending = $derived(status?.busy || (status?.domain && !status.failed && (status.active !== status.domain || (status.wildcard && !status.wildcardActive))));
  const ready = $derived(
    accepted && domain.trim() && email.trim() && (method === "http" || secret.trim()) &&
    (method !== "rfc2136" || (nameserver.trim() && keyName.trim())) &&
    ((method !== "porkbun" && method !== "namecheap") || keyName.trim()) &&
    (method !== "namecheap" || !ddns || ddnsSecret.trim()),
  );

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
  $effect(() => { if (!open) { secret = ""; ddnsSecret = ""; } });

  function configure(remove: boolean) {
    disable = remove;
    domain = status?.domain ?? "";
    method = methods.find(m => m.value === status?.method)?.value ?? "cloudflare";
    email = secret = nameserver = keyName = ddnsSecret = error = "";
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
        keyName: method === "rfc2136" || method === "porkbun" || method === "namecheap" ? keyName.trim() : "",
        ddnsSecret: method === "namecheap" && ddns ? ddnsSecret.trim() : "",
        acceptTerms: accepted, wildcard: method !== "http" && wildcard, ddns: method !== "http" && ddns,
      });
      open = false;
      await refresh();
    } catch (e) {
      error = describe(e);
    } finally {
      secret = "";
      ddnsSecret = "";
      saving = false;
    }
  }
</script>

{#if status}
  <Section title={t("ui-certificate-dashboard-certificate")} description={t("ui-certificate-use-a-domain-you-own-for")}>
    <Row icon="shield" title={status.active ?? t("ui-certificate-private-certificate")}
      subtitle={status.active && status.expires ? t("ui-certificate-let-s-encrypt-renews-automatically-expires")+" " + new Date(status.expires * 1000).toLocaleDateString() : t("ui-certificate-trust-the-server-s-private-ca")}>
      {#snippet trailing()}
        {#if status!.active}<Badge tone="success">{t("ui-certificate-trusted")}</Badge>{/if}
        <Button disabled={status!.busy} onclick={() => configure(false)}>{status!.domain ? t("ui-certificate-change") : t("ui-certificate-set-up")}</Button>
      {/snippet}
    </Row>
    {#if status.domain}
      <Row icon="globe" title={pending ? t("ui-certificate-verifying")+" " + status.domain : status.failed ? t("ui-certificate-could-not-verify")+" " + status.domain : t("ui-certificate-domain-verification")}
        subtitle={status.failed ? t("ui-certificate-check-dns-or-port-80-next")+" " + new Date(status.nextRetry * 1000).toLocaleString() : methods.find(m => m.value === status?.method)?.label}>
        {#snippet trailing()}<Button disabled={status!.busy} onclick={() => configure(true)}>{t("ui-certificate-use-private-ca")}</Button>{/snippet}
      </Row>
      {#if status.wildcard}
        <Row icon="globe" title={"*." + status.domain} subtitle={status.wildcardActive ? t("ui-certificate-wildcard-ready-publish-individual-apps-in") : t("ui-certificate-waiting-for-wildcard-verification")} />
      {/if}
      {#if status.ddns}
        <Row icon="network" title={t("ui-certificate-dynamic-dns")} subtitle={status.dns.failed ? t("ui-certificate-update-failed-retrying-automatically") : status.dns.address ?? t("ui-certificate-checking-external-ipv4-address")}
          detail={status.dns.checked ? t("ui-certificate-last-checked")+" " + new Date(status.dns.checked * 1000).toLocaleString() : undefined} />
      {/if}
    {/if}
  </Section>
{/if}

<Dialog bind:open title={disable ? t("ui-certificate-use-the-private-ca") : t("ui-certificate-trusted-https")} dismissible={!saving}>
  <div class="form">
    {#if disable}
      <p>{t("ui-certificate-stop-renewal-and-dynamic-dns-withdraw")}</p>
    {:else}
      <p>{t("ui-certificate-let-s-encrypt-publishes-the-domain")}</p>
      {#if status?.domain && status.method !== "http"}
        <label><input type="checkbox" bind:checked={reuse} onchange={() => { domain = status?.domain ?? ""; method = status?.method ?? "cloudflare"; secret = ""; }} /> {t("ui-certificate-use-saved-dns-credentials-for")} {status.domain}</label>
      {/if}
      {#if !reuse}
      <TextField label={t("ui-certificate-dashboard-domain")} placeholder={t("ui-certificate-home-example-com")} bind:value={domain} />
      <TextField label={t("ui-certificate-account-email")} type="email" placeholder={t("ui-certificate-owner-example-com")} bind:value={email} />
      <div class="method">{t("ui-certificate-verify-ownership")}<Select label={t("ui-certificate-verification-method")} options={methods} bind:value={method} onchange={() => secret = ""} /></div>
      {#if method === "cloudflare"}
        <TextField label={t("ui-certificate-cloudflare-api-token")} type="password" autocomplete="new-password" bind:value={secret}
          hint={t("ui-certificate-allow-zone-read-and-dns-edit")} />
      {:else if method === "duckdns"}
        <TextField label={t("ui-certificate-duckdns-token")} type="password" autocomplete="new-password" bind:value={secret}
          hint={t("ui-certificate-duckdns-hint")} />
      {:else if method === "porkbun"}
        <TextField label={t("ui-certificate-porkbun-api-key")} bind:value={keyName} />
        <TextField label={t("ui-certificate-porkbun-secret-key")} type="password" autocomplete="new-password" bind:value={secret}
          hint={t("ui-certificate-porkbun-hint")} />
      {:else if method === "namecheap"}
        <TextField label={t("ui-certificate-namecheap-api-user")} bind:value={keyName} />
        <TextField label={t("ui-certificate-namecheap-api-key")} type="password" autocomplete="new-password" bind:value={secret}
          hint={t("ui-certificate-namecheap-hint")} />
        {#if ddns}
          <TextField label={t("ui-certificate-namecheap-ddns-password")} type="password" autocomplete="new-password" bind:value={ddnsSecret} />
        {/if}
      {:else if method === "rfc2136"}
        <TextField label={t("ui-certificate-dns-update-server")} placeholder={t("ui-certificate-ns-example-com-53")} bind:value={nameserver} />
        <TextField label={t("ui-certificate-tsig-key-name")} placeholder={t("ui-certificate-acme-example-com")} bind:value={keyName} />
        <TextField label={t("ui-certificate-tsig-secret")} type="password" autocomplete="new-password" bind:value={secret}
          hint={t("ui-certificate-allow-the-challenge-txt-record-and")} />
      {:else}
        <p>{t("ui-certificate-public-dns-must-point-to-this")}</p>
      {/if}
      {/if}
      {#if method !== "http"}
        <label><input type="checkbox" bind:checked={wildcard} /> {t("ui-certificate-include-a-wildcard-for-app-subdomains")}</label>
        <label><input type="checkbox" bind:checked={ddns} /> {t("ui-certificate-update-this-domain-s-ipv4-address")}</label>
        {#if ddns}<p>{t("ui-certificate-checks-ipify-every-five-minutes-and")}</p>{/if}
      {/if}
      {#if !reuse}<label><input type="checkbox" bind:checked={accepted} /> {t("ui-certificate-i-accept-the")} <a href="https://letsencrypt.org/repository/" target="_blank" rel="noreferrer">{t("ui-certificate-let-s-encrypt-subscriber-agreement")}</a>.</label>{/if}
    {/if}
    {#if error}<p class="error" role="alert">{error}</p>{/if}
  </div>
  {#snippet actions()}
    <Button disabled={saving} onclick={() => open = false}>{t("ui-certificate-cancel")}</Button>
    <Button variant={disable ? "destructive" : "primary"} disabled={saving || (!disable && !reuse && !ready)} onclick={save}>
      {disable ? t("ui-certificate-use-private-ca") : reuse ? t("ui-certificate-save-dns-options") : t("ui-certificate-request-certificate")}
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
