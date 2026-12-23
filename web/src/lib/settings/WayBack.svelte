<script lang="ts">
  // The way back in for an administrator without a password: the menu on the
  // server's own screen.
  import { onMount } from "svelte";
  import { api } from "../api/client";
  import type { WayBackSetting } from "../api/generated/WayBackSetting";
  import { describe } from "../errors";
  import { t } from "../i18n";
  import { Badge, Button, Question, Row, Section, TextField } from "../ui";

  let { preview, asking = false }: { preview?: WayBackSetting; asking?: boolean } = $props();

  // svelte-ignore state_referenced_locally
  let setting = $state<WayBackSetting | undefined>(preview);
  // svelte-ignore state_referenced_locally
  let open = $state(asking);
  let busy = $state(false);
  let password = $state("");
  let error = $state("");
  let failed = $state("");

  async function load() {
    failed = "";
    try { setting = await api.wayBack(); } catch (e) { failed = describe(e); }
  }
  onMount(() => { if (!preview) void load(); });

  async function change(enabled: boolean) {
    busy = true;
    error = "";
    try {
      await api.setWayBack(enabled, password);
      open = false;
      await load();
    } catch (e) {
      error = describe(e);
    } finally {
      busy = false;
      password = "";
    }
  }
</script>

<Section title={t("way-back-section")}>
  <Row icon="key-round" title={t("way-back-title")} subtitle={failed || t("way-back-hint")} detail={failed ? undefined : t("way-back-who")}>
    {#snippet trailing()}
      {#if setting}
        <Badge tone={setting.enabled ? "success" : "neutral"}>{t(setting.enabled ? "account-totp-on-badge" : "account-totp-off-badge")}</Badge>
        <Button onclick={() => { password = error = ""; open = true; }}>{t(setting.enabled ? "way-back-turn-off" : "way-back-turn-on")}</Button>
      {:else if failed}
        <Button onclick={load}>{t("startup-retry")}</Button>
      {/if}
    {/snippet}
  </Row>
</Section>

{#if setting}
  {@const on = setting.enabled}
  <Question
    bind:open
    icon="key-round"
    title={t(on ? "way-back-off-title" : "way-back-on-title")}
    text={t(!on ? "way-back-who" : setting.onlyAdministrator ? "way-back-off-alone" : "way-back-off-body")}
    confirm={t(on ? "way-back-turn-off" : "way-back-turn-on")}
    destructive={on}
    {busy}
    {error}
    onconfirm={() => change(!on)}
  >
    <TextField label={t("server-password")} type="password" autocomplete="current-password" bind:value={password} />
  </Question>
{/if}
