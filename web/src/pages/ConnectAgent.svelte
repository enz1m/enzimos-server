<script lang="ts">
  // The page an agent opens in the browser to ask for access to the server.
  import { onMount } from "svelte";
  import { agentsApi } from "../lib/api/client";
  import type { AgentAccess } from "../lib/api/generated/AgentAccess";
  import type { AgentAsker } from "../lib/api/generated/AgentAsker";
  import { describe } from "../lib/errors";
  import { t } from "../lib/i18n";
  import AgentAccessFields from "../lib/settings/AgentAccessFields.svelte";
  import { AuthCard, Button, TextField } from "../lib/ui";

  let {
    server,
    account,
    query,
    load = agentsApi.ask,
  }: { server: string; account: string; query: string; load?: (query: string) => Promise<AgentAsker> } = $props();

  let asker = $state<AgentAsker>();
  let refused = $state("");
  let error = $state("");
  let busy = $state(false);
  let done = $state(false);
  let password = $state("");
  let access = $state<AgentAccess>({ level: "look", sandboxes: false });
  let days = $state("90");
  const ready = $derived(!busy && !!password && (access.level !== "none" || access.sandboxes));

  onMount(async () => {
    try {
      asker = await load(query);
    } catch (e) {
      refused = describe(e);
    }
  });

  // An agent's own address, such as a program's, may leave this page in view.
  function leave(address: string) {
    done = true;
    location.replace(address);
  }
  async function connect(event: SubmitEvent) {
    event.preventDefault();
    if (!ready) return;
    busy = true;
    error = "";
    try {
      leave((await agentsApi.connect({ query, access, days: Number(days), password })).redirect);
    } catch (e) {
      error = describe(e);
    } finally {
      busy = false;
      password = "";
    }
  }
</script>

{#if refused}
  <AuthCard title={t("connect-agent-refused")} intro={refused}>
    <Button size="lg" onclick={() => location.replace("/")}>{t("not-found-action")}</Button>
  </AuthCard>
{:else if done}
  <AuthCard title={t("connect-agent-done")}><p>{t("connect-agent-done-hint")}</p></AuthCard>
{:else if asker}
  {@const asking = asker}
  <AuthCard dense title={t("connect-agent-title", { server })} intro={t("connect-agent-name", { name: asking.name })}>
    <form onsubmit={connect}>
      <p>{t("connect-agent-account", { account })}</p>
      <h2>{t("agents-access")}</h2>
      <AgentAccessFields bind:access bind:days levels={asking.levels} sandboxes={asking.sandboxes} />
      <TextField label={t("server-password")} type="password" autocomplete="current-password" bind:value={password} {error} />
      <p class="note">{t("connect-agent-browser")}</p>
      <div class="actions">
        <Button size="lg" disabled={busy} onclick={() => leave(asking.decline)}>{t("cancel")}</Button>
        <Button size="lg" variant="primary" type="submit" disabled={!ready}>{t("connect-agent-connect")}</Button>
      </div>
    </form>
  </AuthCard>
{:else}
  <p class="loading" role="status">{t("loading")}</p>
{/if}

<style>
  form { display: flex; flex-direction: column; gap: var(--enz-space-6); }
  h2 { margin: 0; font-size: var(--enz-text-body); font-weight: var(--enz-weight-semibold); }
  p { margin: 0; color: var(--enz-text-muted); }
  .note { font-size: var(--enz-text-footnote); }
  .actions { display: flex; justify-content: flex-end; gap: var(--enz-space-4); }
  .loading { display: grid; place-items: center; min-height: 100vh; }
</style>
