<script lang="ts">
  // The sidebar's place for virtual machines; the VM manager fills it.
  import { t } from "../lib/i18n";
  import { PageHeader, Row, Section } from "../lib/ui";
</script>

<PageHeader title={t("vms-title")} description={t("vms-description")} />
<Section>
  <Row icon="monitor" title={t("vms-coming")} subtitle={t("vms-coming-hint")} />
</Section>
