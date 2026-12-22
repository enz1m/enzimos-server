<script lang="ts">
  import { onMount } from "svelte";
  import { api, type AccountSession } from "../api/client";
  import type { Account } from "../api/generated/Account";
  import { describe } from "../errors";
  import { t } from "../i18n";
  import { Button, Dialog, Row } from "../ui";

  let { user, self, onchanged }: { user: Account; self: boolean; onchanged: () => void } = $props();
  let sessions = $state<AccountSession[]>([]);
  let pending = $state<AccountSession | null>(null);
  let role = $state<Account["role"]>("member");
  let open = $state(false);
  let busy = $state(false);
  let error = $state("");
  let loadError = $state("");
  let loading = $state(true);

  async function load() {
    loading = true;
    loadError = "";
    try {
      sessions = await api.sessions(user.name);
    } catch (e) {
      loadError = describe(e);
    } finally {
      loading = false;
    }
  }
  onMount(() => { void load(); });

  function review(session: AccountSession | null) {
    pending = session;
    role = user.role === "admin" ? "member" : "admin";
    error = "";
    open = true;
  }
  async function save() {
    busy = true;
    try {
      if (pending) await api.revokeSession(user.name, pending.id);
      else await api.changeRole(user, role);
      open = false;
      onchanged();
      await load();
    } catch (e) {
      error = describe(e);
    } finally {
      busy = false;
    }
  }
  const time = (stamp: number) => new Date(stamp * 1000).toLocaleString();
</script>

{#if !self}
  <Row title={t("user-role")} subtitle={t(`role-${user.role}`)}>
    {#snippet trailing()}<Button disabled={busy || loading} onclick={() => review(null)}>{t("user-role-save")}</Button>{/snippet}
  </Row>
{/if}
<Row title={t("user-sessions")}>
  {#snippet trailing()}<Button disabled={busy || loading} onclick={load}>{t("user-sessions-refresh")}</Button>{/snippet}
</Row>
{#if loading}
  <p>{t("loading")}</p>
{:else if loadError}
  <p role="alert">{loadError}</p>
{:else}
  {#each sessions as session (session.id)}
    <Row title={session.client.replace(/^::ffff:/, "")} subtitle={t("user-sessions-seen", { time: time(session.lastSeen) })}
      detail={t("user-sessions-start", { time: time(session.createdAt) })}>
      {#snippet trailing()}
        {#if session.current}{t("user-sessions-current")}
        {:else}<Button disabled={busy} onclick={() => review(session)}>{t("user-sessions-end")}</Button>{/if}
      {/snippet}
    </Row>
  {:else}
    <p>{t("user-sessions-none")}</p>
  {/each}
{/if}

<Dialog bind:open dismissible={!busy} title={pending ? t("user-sessions-confirm", { name: user.name }) : t("user-role-confirm", { name: user.name, role: t(`role-${role}`) })}>
  {#if pending}
    <p>{pending.client.replace(/^::ffff:/, "")} · {t("user-sessions-start", { time: time(pending.createdAt) })}</p>
  {:else}
    <p>{t("user-role-warning")}</p>
  {/if}
  {#if error}<p role="alert">{error}</p>{/if}
  {#snippet actions()}
    <Button autofocus disabled={busy} onclick={() => open = false}>{t("cancel")}</Button>
    <Button variant="primary" disabled={busy} onclick={save}>{t(pending ? "user-sessions-end" : "user-role-save")}</Button>
  {/snippet}
</Dialog>
