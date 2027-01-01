<script lang="ts">
  // What opened an encrypted pool on its former system disk, to be set up again on this one.
  import type { Pool } from "../api/generated/Pool";
  import { api } from "../api/client";
  import { t } from "../i18n";
  import { Button, Row, showToast } from "../ui";
  import UnlockDialog from "./UnlockDialog.svelte";

  let { pool, tpmReady = false, button = false, onchanged }: { pool: Pool; tpmReady?: boolean; /** Only a button for a new passphrase. */ button?: boolean; onchanged: () => void } = $props();

  let passphraseOpen = $state(false);
  let tpmOpen = $state(false);
</script>

{#if button}
  <Button size="md" onclick={() => (passphraseOpen = true)}>{t("pool-passphrase-set")}</Button>
{:else if pool.passphrase === "lost"}
  <Row icon="key-round" title={t("pool-passphrase-new")} subtitle={t("pool-passphrase-lost")}>
    {#snippet trailing()}<Button onclick={() => (passphraseOpen = true)}>{t("pool-passphrase-set")}</Button>{/snippet}
  </Row>
{/if}
{#if tpmReady && !pool.tpmAutoUnlock}
  <Row icon="lock-open" title={t("pool-tpm-offer")} subtitle={t("pool-tpm-offer-hint")}>
    {#snippet trailing()}<Button onclick={() => (tpmOpen = true)}>{t("pool-tpm-offer-set")}</Button>{/snippet}
  </Row>
{/if}

<UnlockDialog
  bind:open={passphraseOpen}
  icon="key-round"
  title={t("pool-passphrase-title", { name: pool.name })}
  body={t("pool-passphrase-body")}
  confirm={t("pool-passphrase-save")}
  label={t("boot-recovery-key")}
  hint=""
  newPassphrase
  unlock={(key, next) => api.setPoolPassphrase(pool.name, key, next)}
  ondone={() => {
    showToast("success", t("pool-passphrase-done", { name: pool.name }));
    onchanged();
  }}
/>
<UnlockDialog
  bind:open={tpmOpen}
  title={t("pool-tpm-offer")}
  body={t("pool-tpm-offer-body", { name: pool.name })}
  confirm={t("way-back-turn-on")}
  label={t("boot-recovery-key")}
  hint=""
  unlock={(key) => api.resealPoolTpm(pool.name, key)}
  ondone={() => {
    showToast("success", t("pool-tpm-offer-done", { name: pool.name }));
    onchanged();
  }}
/>
