<script lang="ts">
  // Paired computers: what each may use, its backups and AI use, cleanup permission and removal.
  // Administrators see every account's computers and choose where backups are kept.
  import { onMount, untrack } from "svelte";
  import { api } from "../lib/api/client";
  import type { Device } from "../lib/api/generated/Device";
  import type { DeviceList } from "../lib/api/generated/DeviceList";
  import type { StorageOverview } from "../lib/api/generated/StorageOverview";
  import { describe } from "../lib/errors";
  import { bytes, relativeTime } from "../lib/format";
  import { dateLocale, t } from "../lib/i18n";
  import ChangeDialog from "../lib/storage/ChangeDialog.svelte";
  import { status as parseSmartPools, type Pool as SmartPool } from "../lib/storage/smart";
  import { Button, Dialog, Menu, PageHeader, Question, Row, Section, Select, TextField, showToast } from "../lib/ui";

  let {
    admin,
    server,
    openShares,
    version = 0,
    load = api.devices,
    loadStorage = api.storage,
  }: {
    admin: boolean;
    server: string;
    openShares?: () => void;
    version?: number;
    load?: () => Promise<DeviceList>;
    loadStorage?: () => Promise<StorageOverview>;
  } = $props();

  let list = $state<DeviceList | null>(null);
  let storage = $state<StorageOverview | null>(null);
  let smartPools = $state<SmartPool[] | null>(null);
  let error = $state("");

  async function refresh() {
    try {
      const [dList, st, rawSmart] = await Promise.all([
        load(),
        admin ? loadStorage() : Promise.resolve(null),
        admin ? api.smartPools().catch(() => null) : Promise.resolve(null),
      ]);
      list = dList;
      storage = st;
      smartPools = rawSmart ? parseSmartPools(rawSmart).pools : null;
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

  let settingUp = $state(false);
  let pool = $state("");
  function startSetup() {
    pool = storage?.pools[0]?.name ?? "";
    settingUp = true;
  }

  let removing = $state<Device | null>(null);
  let removeOpen = $state(false);
  let busy = $state(false);
  async function remove() {
    if (!removing) return;
    busy = true;
    try {
      await api.removeDevice(removing.id);
      showToast("success", t("device-removed", { name: removing.name }));
      removeOpen = false;
      await refresh();
    } catch (e) {
      showToast("error", t("device-remove-failed"), describe(e));
    } finally {
      busy = false;
    }
  }

  async function allowCleanup(device: Device) {
    try {
      await api.allowCleanup(device.id);
      showToast("success", t("device-cleanup-allowed", { name: device.name }));
      await refresh();
    } catch (e) {
      showToast("error", t("device-cleanup-failed"), describe(e));
    }
  }
  async function stopCleanup(device: Device) {
    try {
      await api.stopCleanup(device.id);
      await refresh();
    } catch (e) {
      showToast("error", t("device-cleanup-failed"), describe(e));
    }
  }

  let quotaFor = $state<Device | null>(null);
  let quotaOpen = $state(false);
  let quotaGb = $state("");
  const quotaValid = $derived(quotaGb.trim() === "" || /^\d{1,6}$/.test(quotaGb.trim()));
  function startQuota(device: Device) {
    quotaFor = device;
    quotaGb = device.quotaBytes ? String(Math.round(device.quotaBytes / 1e9)) : "";
    quotaOpen = true;
  }
  async function saveQuota() {
    if (!quotaFor || !quotaValid) return;
    busy = true;
    try {
      const gb = quotaGb.trim() === "" ? 0 : Number(quotaGb.trim());
      await api.setDeviceQuota(quotaFor.id, gb * 1e9);
      quotaOpen = false;
      await refresh();
    } catch (e) {
      showToast("error", t("device-quota-failed"), describe(e));
    } finally {
      busy = false;
    }
  }

  const featureList = (d: Device) => d.features.map((f) => t(`device-feature-${f}`)).join(" · ");
  function subtitle(d: Device): string {
    const parts = [];
    if (admin) parts.push(d.account);
    parts.push(d.lastSeen ? t("device-seen", { when: relativeTime(d.lastSeen) }) : t("device-paired", { when: relativeTime(d.pairedAt) }));
    if (d.features.length) parts.push(featureList(d));
    return parts.join(" · ");
  }
  function usage(d: Device): string {
    const parts = [];
    if (d.cleanupUntil) parts.push(t("device-cleanup-until", { time: clock(d.cleanupUntil) }));
    if (d.features.includes("backups") && list?.backupsReady) {
      parts.push(d.quotaBytes ? t("device-backups-of", { used: bytes(d.backupBytes), quota: bytes(d.quotaBytes) }) : t("device-backups", { used: bytes(d.backupBytes) }));
    }
    if (d.features.includes("ai")) parts.push(t("device-ai-today", { count: d.aiRequestsToday }));
    return parts.join(" · ");
  }
  const clock = (unix: number) => new Date(unix * 1000).toLocaleTimeString(dateLocale(), { hour: "2-digit", minute: "2-digit" });
</script>

<PageHeader title={t("devices-title")} description={t("devices-description", { server })} />

{#if error && !list}
  <Section><Row icon="triangle-alert" title={t("devices-unavailable")} subtitle={error} /></Section>
{:else if list}
  {#if admin && storage}
    <Section title={t("devices-backups-title")}>
      {#if openShares}
        <Row icon="laptop" title={t("share-tm-badge")} subtitle={t("connect-mac-backup")} onclick={openShares} />
      {/if}
      {#if storage.backups}
        <Row icon="archive" title={t("devices-backups-kept", { dataset: storage.backups })} subtitle={t("devices-backups-kept-hint")} />
      {:else if storage.pools.length}
        <Row icon="archive" title={t("devices-backups-none")} subtitle={t("devices-backups-none-hint")}>
          {#snippet trailing()}<Button onclick={startSetup}>{t("devices-backups-set-up")}</Button>{/snippet}
        </Row>
      {:else if !smartPools}
        <Row icon="clock" title={t("storage-starting")} subtitle={t("storage-updates-itself")} />
      {:else if smartPools.length > 0}
        <Row icon="archive" title={t("devices-backups-none")} subtitle={t("devices-backups-pool-required")} />
      {:else}
        <Row icon="archive" title={t("devices-backups-none")} subtitle={t("devices-backups-no-pool")} />
      {/if}
    </Section>
  {/if}

  <Section title={t("devices-list-title")}>
    {#each list.devices as device (device.id)}
      <Row icon="laptop" title={device.name} subtitle={subtitle(device)} detail={usage(device) || undefined}>
        {#snippet trailing()}
          {@const remove = () => { removing = device; removeOpen = true; }}
          {#if admin && list?.backupsReady && device.features.includes("backups")}
            {@const quota = { label: t("device-quota"), onselect: () => startQuota(device) }}
            {#if device.cleanupUntil}
              <Button onclick={() => stopCleanup(device)}>{t("device-cleanup-stop")}</Button>
            {:else}
              <Button onclick={quota.onselect}>{quota.label}</Button>
            {/if}
            <Menu
              items={[
                device.cleanupUntil ? quota : { label: t("device-cleanup"), onselect: () => allowCleanup(device) },
                { label: t("device-remove"), danger: true, onselect: remove },
              ]}
            />
          {:else}
            <Button variant="destructive" onclick={remove}>{t("device-remove")}</Button>
          {/if}
        {/snippet}
      </Row>
    {:else}
      <Row icon="laptop" title={t("devices-none")} subtitle={t("devices-none-hint", { server })} />
    {/each}
  </Section>
{:else}
  <p class="loading">{t("loading")}</p>
{/if}

<ChangeDialog
  icon="archive"
  bind:open={settingUp}
  title={t("devices-backups-set-up-title")}
  confirm={t("devices-backups-set-up-confirm")}
  done={t("devices-backups-ready")}
  request={() => (pool ? { operation: "backups-setup", params: { pool } } : null)}
  ondone={refresh}
>
  {#snippet form()}
    <div class="form">
      <p class="hint">{t("devices-backups-set-up-body")}</p>
      <div class="line">
        <span>{t("devices-backups-pool")}</span>
        <Select label={t("devices-backups-pool")} bind:value={pool} options={(storage?.pools ?? []).map((p) => ({ value: p.name, label: p.name }))} />
      </div>
    </div>
  {/snippet}
</ChangeDialog>

<Question
  bind:open={removeOpen}
  icon="laptop"
  title={t("device-remove-title", { name: removing?.name ?? "" })}
  text={t("device-remove-body", { server })}
  confirm={t("device-remove-confirm")}
  destructive
  {busy}
  onconfirm={remove}
>
  {#if removing?.features.includes("backups")}<p>{t("device-remove-backups", { account: removing.account })}</p>{/if}
  {#if removing?.features.includes("files")}<p>{t("device-remove-files", { account: removing.account })}</p>{/if}
</Question>

<Dialog submitOnEnter={Number(quotaGb) > 0} bind:open={quotaOpen} icon="hard-drive" title={t("device-quota-title", { name: quotaFor?.name ?? "" })} dismissible={!busy}>
  <div class="form">
    <TextField label={t("device-quota-label")} bind:value={quotaGb} hint={t("device-quota-hint")} error={quotaValid ? undefined : t("device-quota-invalid")} />
  </div>
  {#snippet actions()}
    <Button disabled={busy} onclick={() => (quotaOpen = false)}>{t("cancel")}</Button>
    <Button variant="primary" disabled={busy} invalid={!quotaValid} onclick={saveQuota}>{t("device-quota-save")}</Button>
  {/snippet}
</Dialog>

<style>
  .loading { color: var(--enz-text-muted); }
  .form { display: flex; flex-direction: column; gap: var(--enz-space-6); color: var(--enz-text); }
  .line { display: flex; align-items: center; justify-content: space-between; gap: var(--enz-space-6); }
  .hint { margin: 0; color: var(--enz-text-muted); }
</style>
