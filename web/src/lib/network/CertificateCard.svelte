<script lang="ts">
  // Compact Certificate & DDNS card for the Network rail, with the full ACME
  // & Dynamic DNS configuration dialog wired to /api/v1/settings/certificate.
  import { t } from "../i18n";
  import { api, type DashboardCertificate } from "../api/client";
  import { describe } from "../errors";
  import { Badge, Button, Dialog, Icon, Select, TextField } from "../ui";
  import { certStatusSummary } from "./network";

  let {
    status = null,
    open = $bindable(false),
    saveCert = api.setCertificate,
    onchanged,
  }: {
    status: DashboardCertificate | null;
    open?: boolean;
    saveCert?: typeof api.setCertificate;
    onchanged?: () => void;
  } = $props();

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
  const ready = $derived(
    accepted &&
      domain.trim() &&
      email.trim() &&
      (method === "http" || secret.trim()) &&
      (method !== "rfc2136" || (nameserver.trim() && keyName.trim())) &&
      ((method !== "porkbun" && method !== "namecheap") || keyName.trim()) &&
      (method !== "namecheap" || !ddns || ddnsSecret.trim()),
  );
  const summary = $derived(certStatusSummary(status));

  let wasOpen = false;
  let hydratedOnOpen = false;

  function hydrate(remove: boolean) {
    disable = remove;
    domain = status?.domain ?? "";
    method = methods.find((m) => m.value === status?.method)?.value ?? "cloudflare";
    email = secret = nameserver = keyName = ddnsSecret = error = "";
    reuse = !!status?.domain && method !== "http";
    wildcard = !!status?.wildcard;
    ddns = !!status?.ddns;
    accepted = false;
  }

  $effect(() => {
    if (open && !wasOpen) {
      if (!hydratedOnOpen) hydrate(false);
      hydratedOnOpen = false;
    } else if (!open && wasOpen) {
      secret = "";
      ddnsSecret = "";
      disable = false;
      domain = "";
      error = "";
      hydratedOnOpen = false;
    }
    wasOpen = open;
  });

  function openConfigure(remove: boolean) {
    hydrate(remove);
    hydratedOnOpen = true;
    open = true;
  }

  async function save() {
    saving = true;
    error = "";
    try {
      await saveCert(
        disable
          ? null
          : reuse
            ? { domain, method, wildcard, ddns }
            : {
                domain: domain.trim().toLowerCase(),
                email: email.trim(),
                method,
                secret: method === "http" ? "" : secret.trim(),
                nameserver: method === "rfc2136" ? nameserver.trim() : "",
                keyName: method === "rfc2136" || method === "porkbun" || method === "namecheap" ? keyName.trim() : "",
                ddnsSecret: method === "namecheap" && ddns ? ddnsSecret.trim() : "",
                acceptTerms: accepted,
                wildcard: method !== "http" && wildcard,
                ddns: method !== "http" && ddns,
              },
      );
      open = false;
      onchanged?.();
    } catch (e) {
      error = describe(e);
    } finally {
      secret = "";
      ddnsSecret = "";
      saving = false;
    }
  }
</script>

<section class="rail-card" aria-label="Certificate and DDNS">
  <div class="card-head">
    <h3 class="card-title"><Icon name="lock" size={15} /> {t("net-card-cert-ddns")}</h3>
    <Badge tone={summary.tone}>{summary.badge}</Badge>
  </div>
  <div class="domain">{summary.domain}</div>
  <div class="detail">{summary.detail}</div>
  {#if status?.ddns && status.dns.address}
    <div class="ddns-ip">External IP · <span class="mono">{status.dns.address}</span></div>
  {/if}
  <div class="card-actions">
    <Button disabled={status?.busy} onclick={() => openConfigure(false)}>
      {status?.domain ? t("ui-certificate-change") : t("ui-certificate-set-up")}
    </Button>
    {#if status?.domain}
      <Button variant="ghost" disabled={status.busy} onclick={() => openConfigure(true)}>
        {t("ui-certificate-use-private-ca")}
      </Button>
    {/if}
  </div>
</section>

<Dialog
  bind:open
  title={disable ? t("ui-certificate-use-the-private-ca") : t("ui-certificate-trusted-https")}
  dismissible={!saving}
>
  <div class="form">
    {#if disable}
      <p>{t("ui-certificate-stop-renewal-and-dynamic-dns-withdraw")}</p>
    {:else}
      <p>{t("ui-certificate-let-s-encrypt-publishes-the-domain")}</p>
      {#if status?.domain && status.method !== "http"}
        <label class="check">
          <input
            type="checkbox"
            bind:checked={reuse}
            onchange={() => {
              domain = status?.domain ?? "";
              method = status?.method ?? "cloudflare";
              secret = "";
            }}
          />
          <span>{t("ui-certificate-use-saved-dns-credentials-for")} {status.domain}</span>
        </label>
      {/if}
      {#if !reuse}
        <TextField label={t("ui-certificate-dashboard-domain")} placeholder={t("ui-certificate-home-example-com")} bind:value={domain} />
        <TextField label={t("ui-certificate-account-email")} type="email" placeholder={t("ui-certificate-owner-example-com")} bind:value={email} />
        <div class="method">
          <span>{t("ui-certificate-verify-ownership")}</span>
          <Select label={t("ui-certificate-verification-method")} options={methods} bind:value={method} onchange={() => (secret = "")} />
        </div>
        {#if method === "cloudflare"}
          <TextField
            label={t("ui-certificate-cloudflare-api-token")}
            type="password"
            autocomplete="new-password"
            bind:value={secret}
            hint={t("ui-certificate-allow-zone-read-and-dns-edit")}
          />
        {:else if method === "duckdns"}
          <TextField
            label={t("ui-certificate-duckdns-token")}
            type="password"
            autocomplete="new-password"
            bind:value={secret}
            hint={t("ui-certificate-duckdns-hint")}
          />
        {:else if method === "porkbun"}
          <TextField label={t("ui-certificate-porkbun-api-key")} bind:value={keyName} />
          <TextField
            label={t("ui-certificate-porkbun-secret-key")}
            type="password"
            autocomplete="new-password"
            bind:value={secret}
            hint={t("ui-certificate-porkbun-hint")}
          />
        {:else if method === "namecheap"}
          <TextField label={t("ui-certificate-namecheap-api-user")} bind:value={keyName} />
          <TextField
            label={t("ui-certificate-namecheap-api-key")}
            type="password"
            autocomplete="new-password"
            bind:value={secret}
            hint={t("ui-certificate-namecheap-hint")}
          />
          {#if ddns}
            <TextField
              label={t("ui-certificate-namecheap-ddns-password")}
              type="password"
              autocomplete="new-password"
              bind:value={ddnsSecret}
            />
          {/if}
        {:else if method === "rfc2136"}
          <TextField label={t("ui-certificate-dns-update-server")} placeholder={t("ui-certificate-ns-example-com-53")} bind:value={nameserver} />
          <TextField label={t("ui-certificate-tsig-key-name")} placeholder={t("ui-certificate-acme-example-com")} bind:value={keyName} />
          <TextField
            label={t("ui-certificate-tsig-secret")}
            type="password"
            autocomplete="new-password"
            bind:value={secret}
            hint={t("ui-certificate-allow-the-challenge-txt-record-and")}
          />
        {:else}
          <p>{t("ui-certificate-public-dns-must-point-to-this")}</p>
        {/if}
      {/if}
      {#if method !== "http"}
        <label class="check"><input type="checkbox" bind:checked={wildcard} /> <span>{t("ui-certificate-include-a-wildcard-for-app-subdomains")}</span></label>
        <label class="check"><input type="checkbox" bind:checked={ddns} /> <span>{t("ui-certificate-update-this-domain-s-ipv4-address")}</span></label>
        {#if ddns}<p class="hint">{t("ui-certificate-checks-ipify-every-five-minutes-and")}</p>{/if}
      {/if}
      {#if !reuse}
        <label class="check">
          <input type="checkbox" bind:checked={accepted} />
          <span>{t("ui-certificate-i-accept-the")} <a href="https://letsencrypt.org/repository/" target="_blank" rel="noreferrer">{t("ui-certificate-let-s-encrypt-subscriber-agreement")}</a>.</span>
        </label>
      {/if}
    {/if}
    {#if error}<p class="error" role="alert">{error}</p>{/if}
  </div>
  {#snippet actions()}
    <Button disabled={saving} onclick={() => (open = false)}>{t("ui-certificate-cancel")}</Button>
    <Button variant={disable ? "destructive" : "primary"} disabled={saving || (!disable && !reuse && !ready)} onclick={save}>
      {disable ? t("ui-certificate-use-private-ca") : reuse ? t("ui-certificate-save-dns-options") : t("ui-certificate-request-certificate")}
    </Button>
  {/snippet}
</Dialog>

<style>
  .rail-card {
    background: var(--enz-surface);
    border: 1px solid var(--enz-border);
    border-radius: var(--enz-shape-card);
    padding: var(--enz-space-7) var(--enz-space-8);
    display: flex;
    flex-direction: column;
    gap: var(--enz-space-3);
  }
  .card-head {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: var(--enz-space-4);
  }
  .card-title {
    margin: 0;
    font-size: var(--enz-text-body);
    font-weight: var(--enz-weight-semibold);
    color: var(--enz-text);
    display: inline-flex;
    align-items: center;
    gap: var(--enz-space-3);
  }
  .domain {
    font-family: var(--enz-font-mono);
    font-size: var(--enz-text-footnote);
    color: var(--enz-text);
    overflow-wrap: anywhere;
  }
  .detail, .ddns-ip {
    font-size: var(--enz-text-label);
    color: var(--enz-text-muted);
  }
  .mono {
    font-family: var(--enz-font-mono);
    color: var(--enz-text);
  }
  .card-actions {
    display: flex;
    align-items: center;
    gap: var(--enz-space-3);
    flex-wrap: wrap;
    margin-top: var(--enz-space-2);
  }
  .form {
    display: flex;
    flex-direction: column;
    gap: var(--enz-space-5);
  }
  .method {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: var(--enz-space-4);
    flex-wrap: wrap;
  }
  .check {
    display: flex;
    align-items: flex-start;
    gap: var(--enz-space-3);
    font-size: var(--enz-text-body);
    color: var(--enz-text);
    cursor: pointer;
  }
  .check input { margin-top: 3px; }
  p { color: var(--enz-text-muted); margin: 0; font-size: var(--enz-text-body); }
  .hint { font-size: var(--enz-text-label); }
  .error { color: var(--enz-error); }
  a { color: inherit; }
</style>
