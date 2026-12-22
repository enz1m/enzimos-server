<script lang="ts">
  // This server and the servers linked to it, on one page. Administrators
  // link another server once and can end a link from either side.
  import { onMount, untrack } from "svelte";
  import { api } from "../lib/api/client";
  import type { NearbyServer } from "../lib/api/generated/NearbyServer";
  import type { Peer } from "../lib/api/generated/Peer";
  import type { PeerJoinStart } from "../lib/api/generated/PeerJoinStart";
  import type { PeerJoinStarted } from "../lib/api/generated/PeerJoinStarted";
  import type { PeerList } from "../lib/api/generated/PeerList";
  import { describe } from "../lib/errors";
  import { relativeTime } from "../lib/format";
  import { t } from "../lib/i18n";
  import LinkDialog from "../lib/servers/LinkDialog.svelte";
  import ServerCard from "../lib/servers/ServerCard.svelte";
  import Replication from "./Replication.svelte";
  import { Button, Dialog, PageHeader, Row, Section, showToast } from "../lib/ui";

  let {
    server,
    version = 0,
    load = api.peers,
    loadNearby = api.nearbyServers,
    start = api.startLink,
    finish = api.finishLink,
    linkOpen = false,
  }: {
    server: string;
    /** Changes when the server reports that its devices or links changed. */
    version?: number;
    load?: () => Promise<PeerList>;
    loadNearby?: () => Promise<NearbyServer[]>;
    start?: (body: PeerJoinStart) => Promise<PeerJoinStarted>;
    finish?: (id: string, code: string) => Promise<Peer>;
    /** Opens the link dialog at once (screenshots). */
    linkOpen?: boolean;
  } = $props();

  let list = $state<PeerList | null>(null);
  let error = $state("");
  let linking = $state(untrack(() => linkOpen));

  function keepKnownPools(next: PeerList, previous: PeerList | null): PeerList {
    if (!previous) return next;
    const keepThis =
      next.this.poolsBusy && next.this.pools.length === 0 && previous.this.pools.length > 0
        ? { ...next.this, pools: previous.this.pools }
        : next.this;
    const prevPeers = new Map(previous.peers.map((p) => [p.id, p.summary]));
    const peers = next.peers.map((peer) => {
      const prev = prevPeers.get(peer.id);
      if (peer.summary?.poolsBusy && peer.summary.pools.length === 0 && prev?.pools.length) {
        return { ...peer, summary: { ...peer.summary, pools: prev.pools } };
      }
      return peer;
    });
    return { this: keepThis, peers };
  }

  async function refresh() {
    try {
      list = keepKnownPools(await load(), list);
      error = "";
    } catch (e) {
      error = describe(e);
    }
  }
  onMount(refresh);
  $effect(() => {
    void version;
    untrack(refresh);
  });

  let unlinking = $state<Peer | null>(null);
  let unlinkOpen = $state(false);
  let busy = $state(false);
  async function unlink() {
    if (!unlinking) return;
    busy = true;
    try {
      await api.unlinkServer(unlinking.id);
      showToast("success", t("servers-unlinked", { name: unlinking.name }));
      unlinkOpen = false;
      await refresh();
    } catch (e) {
      showToast("error", t("servers-unlink-failed"), describe(e));
    } finally {
      busy = false;
    }
  }

  function address(peer: Peer): string {
    const host = peer.host.includes(":") ? `[${peer.host}]` : peer.host;
    return peer.port === 443 ? `https://${host}/` : `https://${host}:${peer.port}/`;
  }
</script>

<PageHeader title={t("servers-title")} description={t("servers-description")}>
  {#snippet actions()}<Button variant="primary" size="lg" icon="plus" onclick={() => (linking = true)}>{t("servers-link")}</Button>{/snippet}
</PageHeader>

{#if error && !list}
  <Section>
    <Row icon="triangle-alert" title={t("servers-unavailable")} subtitle={error}>
      {#snippet trailing()}<Button onclick={refresh}>{t("startup-retry")}</Button>{/snippet}
    </Row>
  </Section>
{:else if list}
  <div class="servers">
    <ServerCard name={list.this.name} summary={list.this} subtitle={t("servers-this")} />
    {#each list.peers as peer (peer.id)}
      <ServerCard
        name={peer.name}
        summary={peer.summary}
        state={peer.state}
        subtitle={t("servers-linked-by", { host: peer.host, account: peer.linkedBy, when: relativeTime(peer.linkedAt) })}
        lastSeen={peer.lastSeen}
      >
        {#snippet actions()}
          {#if peer.state === "online"}<Button icon="external-link" onclick={() => window.open(address(peer), "_blank", "noopener")}>{t("servers-open")}</Button>{/if}
          <Button variant="destructive" onclick={() => { unlinking = peer; unlinkOpen = true; }}>{t("servers-unlink")}</Button>
        {/snippet}
      </ServerCard>
    {:else}
      <Section>
        <Row icon="server" title={t("servers-none")} subtitle={t("servers-none-hint")}>
          {#snippet trailing()}<Button onclick={() => (linking = true)}>{t("servers-link")}</Button>{/snippet}
        </Row>
      </Section>
    {/each}
  </div>
{:else}
  <p class="loading">{t("loading")}</p>
{/if}

{#if list && load === api.peers}<Replication peers={list.peers} />{/if}

<LinkDialog bind:open={linking} {server} {loadNearby} {start} {finish} onlinked={(peer) => { showToast("success", t("servers-linked", { name: peer.name })); refresh(); }} />

<Dialog bind:open={unlinkOpen} title={t("servers-unlink-title", { name: unlinking?.name ?? "" })} dismissible={!busy}>
  <p class="body">{t("servers-unlink-body", { name: unlinking?.name ?? "", server })}</p>
  {#snippet actions()}
    <Button autofocus disabled={busy} onclick={() => (unlinkOpen = false)}>{t("cancel")}</Button>
    <Button variant="destructive" disabled={busy} onclick={unlink}>{t("servers-unlink-confirm")}</Button>
  {/snippet}
</Dialog>

<style>
  .servers { display: flex; flex-direction: column; gap: var(--enz-space-8); }
  .loading { color: var(--enz-text-muted); }
  .body { margin: 0; color: var(--enz-text); }
</style>
