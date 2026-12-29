<script lang="ts">
  import { validate } from "../lib/ui/validation";
  // The page an agent opens in the browser to ask for access to the server.
  import { onMount } from "svelte";
  import { agentsApi } from "../lib/api/client";
  import type { AgentAccess } from "../lib/api/generated/AgentAccess";
  import type { AgentAsker } from "../lib/api/generated/AgentAsker";
  import { describe } from "../lib/errors";
  import { t } from "../lib/i18n";
  import AgentAccessFields from "../lib/settings/AgentAccessFields.svelte";
  import Logo from "../lib/brand/Logo.svelte";
  import { allowed } from "../lib/settings/agents";
  import { AuthCard, Button, Dialog, TextField } from "../lib/ui";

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
      const asking = await load(query);
      // Sandboxes are never chosen in advance, and neither is the server beside them.
      if (asking.sandboxes) access.level = "none";
      asker = asking;
    } catch (e) {
      refused = describe(e);
    }
  });

  function leave(address: string) {
    done = true;
    location.replace(address);
  }
  async function connect() {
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
  <div class="page">
    <Logo variant="horizontal" height={24} />
    <Dialog
      open
      dismissible={false}
      icon="sparkles"
      title={t("connect-agent-title", { server })}
      facts={[
        { label: t("connect-agent-name"), value: asking.name },
        { label: t("connect-agent-account"), value: account },
        ...(allowed(access).length ? [{ label: t("connect-agent-can"), value: allowed(access).join(", ") }] : []),
      ]}
    >
      <form use:validate={() => !ready} onsubmit={(e) => { e.preventDefault(); void connect(); }}>
        <p>{t("connect-agent-check")}</p>
        <AgentAccessFields bind:access bind:days levels={asking.levels} sandboxes={asking.sandboxes}>
          <TextField label={t("server-password")} type="password" autocomplete="current-password" bind:value={password} {error} />
        </AgentAccessFields>
        <p class="note">{t("connect-agent-browser")}</p>
      </form>
      {#snippet actions()}
        <Button disabled={busy} onclick={() => leave(asking.decline)}>{t("cancel")}</Button>
        <Button variant="primary" disabled={busy} invalid={!ready} onclick={connect}>{t("connect-agent-connect")}</Button>
      {/snippet}
    </Dialog>
  </div>
{:else}
  <p class="loading" role="status">{t("loading")}</p>
{/if}

<style>
  .page { display: grid; justify-items: center; align-content: start; min-height: 100vh; padding: var(--enz-space-10); }
  .page :global(dialog::backdrop) { background: none; }
  form { display: flex; flex-direction: column; gap: var(--enz-space-6); }
  p { margin: 0; color: var(--enz-text-muted); }
  .note { font-size: var(--enz-text-footnote); }
  .loading { display: grid; place-items: center; min-height: 100vh; }
</style>
