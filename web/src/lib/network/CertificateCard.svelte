<script lang="ts">
  // Compact certificate and dynamic DNS card for the Network rail.
  import { t } from "../i18n";
  import { api, type DashboardCertificate } from "../api/client";
  import { Badge, Button, Icon } from "../ui";
  import CertificateDialog from "./CertificateDialog.svelte";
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

  let remove = $state(false);
  const summary = $derived(certStatusSummary(status, t));

  // Opened from elsewhere on the page, it sets a certificate up.
  $effect(() => {
    if (!open) remove = false;
  });
  function configure(back: boolean) {
    remove = back;
    open = true;
  }
</script>

<section class="rail-card" aria-label={t("net-card-cert-ddns")}>
  <div class="card-head">
    <h3 class="card-title"><Icon name="lock" size={15} /> {t("net-card-cert-ddns")}</h3>
    <Badge tone={summary.tone}>{summary.badge}</Badge>
  </div>
  <div class="domain">{summary.domain}</div>
  <div class="detail">{summary.detail}</div>
  {#if status?.ddns && status.dns.address}
    <div class="ddns-ip">{t("net-external-ip")} · <span class="mono">{status.dns.address}</span></div>
  {/if}
  <div class="card-actions">
    <Button disabled={status?.busy} onclick={() => configure(false)}>
      {status?.domain ? t("ui-certificate-change") : t("ui-certificate-set-up")}
    </Button>
    {#if status?.domain}
      <Button variant="ghost" disabled={status.busy} onclick={() => configure(true)}>
        {t("ui-certificate-use-private-ca")}
      </Button>
    {/if}
  </div>
</section>

<CertificateDialog bind:open {remove} {status} {saveCert} onsaved={onchanged} />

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
</style>
