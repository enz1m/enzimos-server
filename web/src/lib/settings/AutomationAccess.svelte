<script lang="ts">
  import { t } from "../i18n";
  import { onMount } from "svelte";
  import { api } from "../api/client";
  import { Button, Row, Section } from "../ui";
  let enabled = $state<boolean>();
  let error = $state("");
  async function load(action: string) {
    try {
      error = "";
      enabled = (await api.automation<{enabled: boolean}>({action})).enabled;
    } catch { error = t("ui-automation-access-could-not-verify-full-access-check-the"); }
  }
  onMount(() => { void load("list"); });
</script>
<Section title={t("ui-automation-access-automation")} description={t("ui-automation-access-root-scripts-and-terminals-can-erase")}>
  <Row icon="calendar-clock" title={enabled === undefined ? t("ui-automation-access-full-access") : enabled ? t("ui-automation-access-full-access-is-on") : t("ui-automation-access-full-access-is-off")}
    subtitle={error || (enabled ? t("ui-automation-access-turning-off-disarms-all-full-access") : t("ui-automation-access-press-alt-f2-on-this-server"))}>
    {#snippet trailing()}
    {#if enabled}<Button variant="destructive" onclick={() => load("disable")}>{t("ui-automation-access-turn-off")}</Button>{/if}
    <Button onclick={() => load("list")}>{t("ui-automation-access-refresh")}</Button>
    {/snippet}
  </Row>
</Section>
