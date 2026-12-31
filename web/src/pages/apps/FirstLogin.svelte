<script lang="ts">
  import { request } from "../../lib/api/client";
  import { describe } from "../../lib/errors";
  import { t } from "../../lib/i18n";
  import { Button, Row } from "../../lib/ui";
  import { holdPage } from "../../lib/updated";

  let { id, added }: { id: string; added: boolean } = $props();
  let busy = $state(false);
  let password = $state("");
  let error = $state("");
  // Someone may be writing it down.
  $effect(() => {
    if (password) return holdPage();
  });
  async function reveal() {
    busy = true;
    error = "";
    try {
      password = (await request<{ password: string }>("POST", `/apps/${encodeURIComponent(id)}/first-login`)).password;
    } catch (e) {
      error = describe(e);
    } finally {
      busy = false;
    }
  }
</script>

<Row title={id === "pihole" ? t("login-password") : "admin"} subtitle={error || t(added ? "apps-first-password-added" : "apps-first-password")}>
  {#snippet trailing()}
    {#if password}
      <code>{password}</code>
      <Button onclick={() => (password = "")}>{t("power-ups-hide")}</Button>
    {:else}
      <Button disabled={busy} onclick={reveal}>{t("power-ups-show")}</Button>
    {/if}
  {/snippet}
</Row>

<style>
  code { overflow-wrap: anywhere; user-select: all; }
</style>
