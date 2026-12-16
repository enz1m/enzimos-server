<script lang="ts">
  import type { Account } from "../lib/api/generated/Account";
  import { t } from "../lib/i18n";
  import SharePassword from "../lib/storage/SharePassword.svelte";
  import { Badge, PageHeader, Row, Section } from "../lib/ui";

  let { account, onchanged, preview }: { account: Account; onchanged: () => void; preview?: "generated" | "change" | "off" } = $props();
</script>

<PageHeader title={t("account-title")} description={t("account-description")} />

<Section>
  <Row icon="user" title={account.name}>
    {#snippet trailing()}<Badge tone={account.role === "admin" ? "accent" : "neutral"}>{t(`role-${account.role}`)}</Badge>{/snippet}
  </Row>
</Section>
<Section title={t("account-shares-title")} description={t("share-password-why")}>
  <SharePassword name={account.name} has={account.sharePassword} self explain={false} {onchanged} {preview} />
</Section>
