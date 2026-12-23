<script lang="ts">
  import { dateLocale, t } from "../i18n";
  import { onMount } from "svelte";
  import { api, type DashboardCertificate } from "../api/client";
  import CertificateDialog, { certificateMethods } from "../network/CertificateDialog.svelte";
  import { Badge, Button, Row, Section } from "../ui";
  import { pollVisible } from "../poll";

  let status = $state<DashboardCertificate>();
  let open = $state(false);
  let remove = $state(false);
  const pending = $derived(status?.busy || (status?.domain && !status.failed && (status.active !== status.domain || (status.wildcard && !status.wildcardActive))));

  async function refresh() {
    try {
      status = await api.certificate();
    } catch {
      status = undefined;
    }
  }
  onMount(() => {
    void refresh();
    return pollVisible(() => { if (!open) void refresh(); }, 10000);
  });

  function configure(back: boolean) {
    remove = back;
    open = true;
  }
</script>

{#if status}
  <Section title={t("ui-certificate-dashboard-certificate")} description={t("ui-certificate-use-a-domain-you-own-for")}>
    <Row icon="shield" title={status.active ?? t("ui-certificate-private-certificate")}
      subtitle={status.active && status.expires ? t("ui-certificate-let-s-encrypt-renews-automatically-expires")+" " + new Date(status.expires * 1000).toLocaleDateString(dateLocale()) : t("ui-certificate-trust-the-server-s-private-ca")}>
      {#snippet trailing()}
        {#if status!.active}<Badge tone="success">{t("ui-certificate-trusted")}</Badge>{/if}
        <Button disabled={status!.busy} onclick={() => configure(false)}>{status!.domain ? t("ui-certificate-change") : t("ui-certificate-set-up")}</Button>
      {/snippet}
    </Row>
    {#if status.domain}
      <Row icon="globe" title={pending ? t("ui-certificate-verifying")+" " + status.domain : status.failed ? t("ui-certificate-could-not-verify")+" " + status.domain : t("ui-certificate-domain-verification")}
        subtitle={status.failed ? t("ui-certificate-check-dns-or-port-80-next")+" " + new Date(status.nextRetry * 1000).toLocaleString(dateLocale()) : certificateMethods(status.http).find(m => m.value === status?.method)?.label}>
        {#snippet trailing()}<Button disabled={status!.busy} onclick={() => configure(true)}>{t("ui-certificate-use-private-ca")}</Button>{/snippet}
      </Row>
      {#if status.wildcard}
        <Row icon="globe" title={"*." + status.domain} subtitle={status.wildcardActive ? t("ui-certificate-wildcard-ready-publish-individual-apps-in") : t("ui-certificate-waiting-for-wildcard-verification")} />
      {/if}
      {#if status.ddns}
        <Row icon="network" title={t("ui-certificate-dynamic-dns")} subtitle={status.dns.failed ? t("ui-certificate-update-failed-retrying-automatically") : status.dns.address ?? t("ui-certificate-checking-external-ipv4-address")}
          detail={status.dns.checked ? t("ui-certificate-last-checked")+" " + new Date(status.dns.checked * 1000).toLocaleString(dateLocale()) : undefined} />
      {/if}
    {/if}
  </Section>
{/if}

<CertificateDialog bind:open {remove} {status} onsaved={refresh} />

