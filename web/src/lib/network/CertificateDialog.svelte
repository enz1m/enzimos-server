<script lang="ts" module>
  import { t } from "../i18n";

  /** The ways to prove a domain is yours. */
  export const certificateMethods = (http: boolean | undefined) => [
    { value: "cloudflare", label: "Cloudflare DNS" },
    { value: "duckdns", label: "DuckDNS" },
    { value: "porkbun", label: "Porkbun DNS" },
    { value: "namecheap", label: "Namecheap DNS" },
    { value: "rfc2136", label: t("ui-certificate-dynamic-dns-rfc-2136") },
    ...(http ? [{ value: "http", label: t("ui-certificate-http-on-port-80") }] : []),
  ];
</script>

<script lang="ts">
  // Sets up a public certificate and dynamic DNS for the dashboard, or goes
  // back to the private one. Used by Settings and Network.
  import { untrack } from "svelte";
  import { api, type DashboardCertificate } from "../api/client";
  import { describe } from "../errors";
  import { Button, Dialog, SelectField, TextField } from "../ui";

  let {
    open = $bindable(false),
    remove = false,
    status,
    saveCert = api.setCertificate,
    onsaved,
  }: {
    open?: boolean;
    /** Go back to the private certificate. */
    remove?: boolean;
    status: DashboardCertificate | null | undefined;
    saveCert?: typeof api.setCertificate;
    onsaved?: () => void;
  } = $props();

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

  const methods = $derived(certificateMethods(status?.http));
  const ready = $derived(
    accepted &&
      domain.trim() &&
      email.trim() &&
      (method === "http" || secret.trim()) &&
      (method !== "rfc2136" || (nameserver.trim() && keyName.trim())) &&
      ((method !== "porkbun" && method !== "namecheap") || keyName.trim()) &&
      (method !== "namecheap" || !ddns || ddnsSecret.trim()),
  );
  const facts = $derived([
    { label: t("ui-certificate-dashboard-domain"), value: domain.trim() || "–" },
    { label: t("ui-certificate-verification-method"), value: methods.find((m) => m.value === method)?.label ?? method },
  ]);

  function useSaved() {
    domain = status?.domain ?? "";
    method = methods.find((m) => m.value === status?.method)?.value ?? "cloudflare";
    secret = "";
  }
  // The status keeps being read again while this is open, and must not reset the form.
  $effect(() => {
    if (!open) return;
    untrack(() => {
      useSaved();
      email = nameserver = keyName = ddnsSecret = error = "";
      reuse = !!status?.domain && method !== "http";
      wildcard = !!status?.wildcard;
      ddns = !!status?.ddns;
      accepted = false;
    });
    return () => (secret = ddnsSecret = "");
  });

  async function save() {
    saving = true;
    error = "";
    try {
      await saveCert(
        remove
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
      onsaved?.();
    } catch (e) {
      error = describe(e);
    } finally {
      secret = "";
      ddnsSecret = "";
      saving = false;
    }
  }
</script>

{#snippet token(label: string, hint?: string)}
  <TextField {label} {hint} type="password" autocomplete="new-password" bind:value={secret} />
{/snippet}

<Dialog
  bind:open
  icon="lock"
  facts={remove ? [] : facts}
  title={remove ? t("ui-certificate-use-the-private-ca") : t("ui-certificate-trusted-https")}
  dismissible={!saving}
>
  <div class="form">
    {#if remove}
      <p>{t("ui-certificate-stop-renewal-and-dynamic-dns-withdraw")}</p>
    {:else}
      {#if status?.domain && status.method !== "http"}
        <label class="check">
          <input type="checkbox" bind:checked={reuse} onchange={useSaved} />
          <span>{t("ui-certificate-use-saved-dns-credentials-for")} {status.domain}</span>
        </label>
      {/if}
      {#if !reuse}
        <TextField label={t("ui-certificate-dashboard-domain")} placeholder={t("ui-certificate-home-example-com")} bind:value={domain} />
        <TextField label={t("ui-certificate-account-email")} type="email" placeholder={t("ui-certificate-owner-example-com")} bind:value={email} />
        <SelectField label={t("ui-certificate-verify-ownership")} options={methods} bind:value={() => method, (next) => { method = next; secret = ""; }} />
        {#if method === "cloudflare"}
          {@render token(t("ui-certificate-cloudflare-api-token"), t("ui-certificate-allow-zone-read-and-dns-edit"))}
        {:else if method === "duckdns"}
          {@render token(t("ui-certificate-duckdns-token"), t("ui-certificate-duckdns-hint"))}
        {:else if method === "porkbun"}
          <TextField label={t("ui-certificate-porkbun-api-key")} bind:value={keyName} />
          {@render token(t("ui-certificate-porkbun-secret-key"), t("ui-certificate-porkbun-hint"))}
        {:else if method === "namecheap"}
          <TextField label={t("ui-certificate-namecheap-api-user")} bind:value={keyName} />
          {@render token(t("ui-certificate-namecheap-api-key"), t("ui-certificate-namecheap-hint"))}
          {#if ddns}
            <TextField label={t("ui-certificate-namecheap-ddns-password")} type="password" autocomplete="new-password" bind:value={ddnsSecret} />
          {/if}
        {:else if method === "rfc2136"}
          <TextField label={t("ui-certificate-dns-update-server")} placeholder={t("ui-certificate-ns-example-com-53")} bind:value={nameserver} />
          <TextField label={t("ui-certificate-tsig-key-name")} placeholder={t("ui-certificate-acme-example-com")} bind:value={keyName} />
          {@render token(t("ui-certificate-tsig-secret"), t("ui-certificate-allow-the-challenge-txt-record-and"))}
        {:else}
          <p class="hint">{t("ui-certificate-public-dns-must-point-to-this")}</p>
        {/if}
      {/if}
      {#if method !== "http"}
        <label class="check">
          <input type="checkbox" bind:checked={wildcard} />
          <span>{t("ui-certificate-include-a-wildcard-for-app-subdomains")}</span>
        </label>
        <label class="check">
          <input type="checkbox" bind:checked={ddns} />
          <span>{t("ui-certificate-update-this-domain-s-ipv4-address")}{#if ddns}<small>{t("ui-certificate-checks-ipify-every-five-minutes-and")}</small>{/if}</span>
        </label>
      {/if}
      {#if !reuse}
        <label class="check">
          <input type="checkbox" bind:checked={accepted} />
          <span>
            {t("ui-certificate-i-accept-the")}
            <a href="https://letsencrypt.org/repository/" target="_blank" rel="noreferrer">{t("ui-certificate-let-s-encrypt-subscriber-agreement")}</a>
            <small>{t("ui-certificate-let-s-encrypt-publishes-the-domain")}</small>
          </span>
        </label>
      {/if}
    {/if}
    {#if error}<p class="error" role="alert">{error}</p>{/if}
  </div>
  {#snippet actions()}
    <Button disabled={saving} onclick={() => (open = false)}>{t("cancel")}</Button>
    <Button variant={remove ? "destructive" : "primary"} disabled={saving || (!remove && !reuse && !ready)} onclick={save}>
      {remove ? t("ui-certificate-use-private-ca") : reuse ? t("ui-certificate-save-dns-options") : t("ui-certificate-request-certificate")}
    </Button>
  {/snippet}
</Dialog>

<style>
  .form { display: flex; flex-direction: column; gap: var(--enz-space-5); }
  .check { display: flex; align-items: flex-start; gap: var(--enz-space-3); color: var(--enz-text); cursor: pointer; }
  .check input { margin-top: 3px; }
  small { display: block; }
  small, .hint { font-size: var(--enz-text-label); color: var(--enz-text-muted); }
  p { margin: 0; }
  .error { color: var(--enz-error); }
  a { color: inherit; }
</style>
