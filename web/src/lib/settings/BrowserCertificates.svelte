<script lang="ts">
  // The server's public certificates, for people to trust in their browser.
  // Two files: browsers take only one certificate from each file.
  import { agentsApi } from "../api/client";
  import { describe } from "../errors";
  import { t } from "../i18n";
  import { Button, Row, showToast } from "../ui";

  let { load = agentsApi.certificate }: { load?: typeof agentsApi.certificate } = $props();

  async function save(kind: "caPem" | "appsCaPem", name: string) {
    try {
      const pem = (await load())[kind];
      const a = document.createElement("a");
      a.href = URL.createObjectURL(new Blob([pem], { type: "application/x-x509-ca-cert" }));
      a.download = name;
      a.click();
      URL.revokeObjectURL(a.href);
    } catch (e) {
      showToast("error", t("settings-certificates"), describe(e));
    }
  }
</script>

<Row icon="shield-check" title={t("settings-certificates")} subtitle={t("settings-certificates-hint")} detail={t("settings-certificates-how")}>
  {#snippet trailing()}
    <Button icon="download" onclick={() => save("caPem", "enzimos-server-dashboard.crt")}>{t("settings-certificates-dashboard")}</Button>
    <Button icon="download" onclick={() => save("appsCaPem", "enzimos-server-apps.crt")}>{t("settings-certificates-apps")}</Button>
  {/snippet}
</Row>
