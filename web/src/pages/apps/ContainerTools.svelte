<script lang="ts">
  import { api, type AppSample as Sample } from "../../lib/api/client";
  import { t } from "../../lib/i18n";
  import { describe } from "../../lib/errors";
  import { Button, Dialog, TextField } from "../../lib/ui";
  import Terminal from "../Terminal.svelte";
  import { usage, totals } from "./usage";
  import type { Stack } from "./import";

  // `closed` says why the app can't be opened now.
  let { id, stack, closed = "" }: { id: string; stack?: Stack; closed?: string } = $props();
  let selected = $state<Sample>();
  let challenge = $state("");
  let code = $state("");
  let terminal = $state("");
  let error = $state("");
  let logs = $state("");
  let open = $state(false);
  let busy = $state(false);

  function links(stack: Stack) {
    return Object.entries(stack.services).flatMap(([service, s]) =>
      (s.ports ?? [])
        .filter((p) => p.protocol === "tcp" && !p.hostIp.startsWith("127.") && p.hostIp !== "::1")
        .map((p) => {
          const host = ["", "0.0.0.0", "::"].includes(p.hostIp) ? location.hostname : p.hostIp;
          const scheme = [443, 8443, 9443].includes(p.target) ? "https" : "http";
          return { service, port: p.published, url: scheme + "://" + host + ":" + p.published + "/" };
        }),
    );
  }
  async function show(row?: Sample) {
    if (busy) return;
    if (!open) {
      selected = row;
      challenge = error = code = logs = terminal = "";
      open = true;
    }
    busy = true;
    try {
      if (!row) logs = (await api.appLogs(id)).logs || t("apps-logs-empty");
      else {
        const response = await api.automation<{ id?: string; challenge?: string }>({
          action: "terminal-open",
          mode: "root",
          container: row.container,
          challenge,
          code,
        });
        challenge = response.challenge ?? "";
        terminal = response.id ?? "";
      }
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
  {#if stack}
    <Button onclick={() => show()}>{t("apps-logs")}</Button>
    {#each links(stack) as link}
      {#if closed}
        <span class="open-link disabled" role="link" aria-disabled="true" title={closed}>{t("apps-open")} · {link.service} ({link.port})</span>
      {:else}
        <a class="open-link" href={link.url} target="_blank" rel="noopener noreferrer">{t("apps-open")} · {link.service} ({link.port})</a>
      {/if}
    {:else}
      <span class="open-link disabled" role="link" aria-disabled="true" title={t("ui-custom-state-no-page")}>{t("apps-open")}</span>
    {/each}
  {/if}
  {#each $usage.filter((r) => r.app === id) as row (row.container)}
    <Button disabled={busy} onclick={() => show(row)}>{t("ops-shell")} · {row.service}</Button>
  {/each}
</div>

{#if open}
  <Dialog
    bind:open
    title={selected ? t("ops-shell") + " · " + selected.service : t("apps-logs")}
    wide
    dismissible={!busy}
  >
    {#if error}<p role="alert">{error}</p>
    {:else if terminal && open}<Terminal id={terminal} root close={() => (open = false)} />
    {:else if challenge}
      <p>{t("ops-shell-hint")}</p>
      <TextField type="password" label={t("ops-code")} bind:value={code} />
    {:else if busy}<p>{t("loading")}</p>
    {:else}<pre>{logs}</pre>{/if}
    {#snippet actions()}
      <Button disabled={busy} onclick={() => (open = false)}>{t("close")}</Button>
      {#if challenge}<Button disabled={busy || !code} onclick={() => show(selected)}>{t("ops-shell")}</Button>{/if}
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
  a {
    color: var(--enz-accent);
  }
  pre {
    white-space: pre-wrap;
    overflow-wrap: anywhere;
    max-height: 55vh;
    overflow: auto;
  }
  .open-link { color: var(--enz-accent); text-decoration: none; font-weight: var(--enz-weight-medium); }
  a.open-link:hover { text-decoration: underline; }
  .open-link.disabled { color: var(--enz-text-muted); opacity: 0.6; cursor: not-allowed; }
</style>
