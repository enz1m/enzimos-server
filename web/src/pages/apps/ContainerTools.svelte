<script lang="ts">
  import { api, type AppSample as Sample } from "../../lib/api/client";
  import { t } from "../../lib/i18n";
  import { describe } from "../../lib/errors";
  import { Button, Dialog, TextField } from "../../lib/ui";
  import Terminal from "../Terminal.svelte";
  import { usage, totals } from "./usage";

  let { id }: { id: string } = $props();
  let selected = $state<Sample>();
  let challenge = $state("");
  let code = $state("");
  let terminal = $state("");
  let error = $state("");
  let open = $state(false);
  let busy = $state(false);

  async function show(row: Sample) {
    if (busy) return;
    if (!open) {
      selected = row;
      challenge = error = code = terminal = "";
      open = true;
    }
    busy = true;
    try {
      const response = await api.automation<{ id?: string; challenge?: string }>({
        action: "terminal-open",
        mode: "root",
        container: row.container,
        challenge,
        code,
      });
      challenge = response.challenge ?? "";
      terminal = response.id ?? "";
    } catch (e) {
      error = describe(e);
      challenge = "";
    } finally {
      busy = false;
      code = "";
    }
  }
</script>

<div class="tools">
  <span>{totals($usage, id)}</span>
  {#each $usage.filter((r) => r.app === id) as row (row.container)}
    <Button disabled={busy} onclick={() => show(row)}>{t("ops-shell")} · {row.service}</Button>
  {/each}
</div>

{#if open}
  <Dialog
    bind:open
    title={t("ops-shell") + " · " + (selected?.service ?? "")}
    wide
    icon={terminal || error ? undefined : "monitor"}
    dismissible={!busy}
  >
    {#if error}<p role="alert">{error}</p>
    {:else if terminal && open}<Terminal id={terminal} root close={() => (open = false)} />
    {:else if challenge}
      <p>{t("ops-shell-hint")}</p>
      <TextField type="password" label={t("ops-code")} bind:value={code} />
    {:else if busy}<p>{t("loading")}</p>{/if}
    {#snippet actions()}
      <Button disabled={busy} onclick={() => (open = false)}>{t("close")}</Button>
      {#if challenge}<Button variant="primary" disabled={busy} invalid={!code} onclick={() => selected && show(selected)}>{t("ops-shell")}</Button>{/if}
    {/snippet}
  </Dialog>
{/if}

<style>
  .tools {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: var(--enz-space-3);
  }
</style>
