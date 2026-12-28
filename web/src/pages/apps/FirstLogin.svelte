<script lang="ts">
  import { onMount } from "svelte";
  import { request } from "../../lib/api/client";
  import { describe } from "../../lib/errors";
  import { t } from "../../lib/i18n";
  import { Button, Row } from "../../lib/ui";

  let { id }: { id: string } = $props();
  let available = $state(false);
  let busy = $state(false);
  let password = $state("");
  let error = $state("");
  const endpoint = () => `/apps/${encodeURIComponent(id)}/first-login`;

  onMount(() => {
    request<{ available: boolean }>("POST", endpoint(), { reveal: false })
      .then((reply) => (available = reply.available))
      .catch(() => {});
  });

  async function reveal() {
    busy = true;
    try {
      password = (await request<{ password: string }>("POST", endpoint(), { reveal: true })).password;
      available = false;
    } catch (e) {
      error = describe(e);
    } finally {
      busy = false;
    }
  }
</script>

{#if available || password}
  <Row title="admin" subtitle={error || t("apps-first-password")}>
    {#snippet trailing()}
      {#if password}
        <code>{password}</code>
        <Button onclick={() => (password = "")}>{t("power-ups-hide")}</Button>
      {:else}
        <Button disabled={busy} onclick={reveal}>{t("power-ups-show")}</Button>
      {/if}
    {/snippet}
  </Row>
{/if}

<style>
  code { overflow-wrap: anywhere; user-select: all; }
</style>
