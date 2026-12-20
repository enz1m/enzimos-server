<script lang="ts">
  import DatasetActions from "../../lib/storage/DatasetActions.svelte";
  import SmartPool from "./SmartPool.svelte";
  import SmartChange from "../../lib/storage/SmartChange.svelte";
  import type {Account} from "../../lib/api/generated/Account";
  import {status, writable, resolved, eligible, protect, stable, type Status, type Draft} from "../../lib/storage/smart";
  import { onMount, tick, untrack } from "svelte";
  import type { Pool } from "../../lib/api/generated/Pool";
  import type { StorageOverview } from "../../lib/api/generated/StorageOverview";
  import type { PoolCheck } from "../../lib/api/generated/PoolCheck";
  import { api, finished } from "../../lib/api/client";
  import { describe, describeOperationError } from "../../lib/errors";
  import UnlockDialog from "../../lib/storage/UnlockDialog.svelte";
  import { bytes, relativeTime } from "../../lib/format";
  import { t } from "../../lib/i18n";
  import ChangeDialog from "../../lib/storage/ChangeDialog.svelte";
  import { transportName } from "../../lib/storage/roles";
  import Disks from "./Disks.svelte";
  import PoolChange, { type Mode as ChangeMode } from "../../lib/storage/PoolChange.svelte";
  import { Badge, Button, Dialog, Icon, Meter, PageHeader, Row, Section, Segmented, Select, TextField, showToast } from "../../lib/ui";

  let {
    storage: initialStorage,
    accounts,
    loadStorage,
    onchanged,
    openShares,
    tab = $bindable("pools"),
    preview,
    openDisk,
  }: {
    storage: StorageOverview;
    accounts: Account[];
    loadStorage:typeof api.storage;
    onchanged: () => void;
    openShares?: () => void;
    tab?: string;
    /** Opens the change chooser, or one change, on the first pool (screenshots). */
    preview?: string;
    /** Opens this disk's details on the disks tab (screenshots). */
    openDisk?: string;
  } = $props();

  let smart = $state<Status | null>(null);
  let unavailable = $state(false);
  let revision = 0;
  let latest = $state<StorageOverview>();
  let draft = $state<Draft>();
  let choosing = $state(false);
  const pendingKey = location.pathname.endsWith("/demo.html") ? "smart-pending-demo" : "smart-pending";
  let pending = $state(localStorage.getItem(pendingKey) ?? "");
  const formKey = pendingKey + "-form";
  let expired = $state(false);
  let burns = $state<string[] | null>(null);
  let previous: { kind: string; pool?: string; folder?: string; area?: string } | undefined;

  function again() {
    const pool = items.find(p => p.pool === previous?.pool);
    const folder = pool?.inventory?.folders.find(f => f.id === previous?.folder);
    expired = false;
    terminal = "";
    if (previous && (!previous.pool || (pool && (writable(pool) || pool.recovery.action === previous.kind) &&
        (!previous.folder || folder) && (!previous.area || pool.inventory?.areas.some(a => a.id === previous?.area))))) {
      openSmart({ kind: previous.kind, pool, folder, area: previous.area });
    } else if (pool) focusPool(pool.pool);
    else choosing = true;
  }
  function focusPool(id: string) {
    document.querySelector<HTMLElement>('[data-smart-pool="' + CSS.escape(id) + '"]')?.focus();
  }
  let terminal = $state("");
  let live = $state("");
  const raw = $derived(latest ?? initialStorage);
  const storage = $derived({
    ...raw,
    disks: protect(raw.disks, smart).map(d =>
      d.role.kind === "empty" && (!burns || burns.includes(d.disk.id))
        ? { ...d, role: { kind: "inUse" as const, reason: burns ? t("ui-pools-burn-in-in-progress") : t("ui-pools-checking-burn-in-status") } }
        : d),
  });
  const stamp = $derived(JSON.stringify(storage.disks.map(stable).sort((a, b) => String(a[0]).localeCompare(String(b[0])))));
  const items = $derived(
    (smart?.pools ?? [])
      .filter((p) => p.recordState !== "destroyed" || p.job)
      .sort((a, b) => Number(a.recovery.action === "none") - Number(b.recovery.action === "none")),
  );
  const enabled = $derived(smart?.supported === true && !smart.activity && !pending && !unavailable);
  let origin: HTMLElement | null = null;
  function openSmart(next: Draft) {
    if (!enabled) return;
    const active = document.activeElement;
    if (active instanceof HTMLElement && active !== document.body && !active.closest("dialog")) origin = active;
    draft = next;
  }
  async function closeSmart() {
    const target = origin, poolId = draft?.pool?.pool;
    draft = undefined;
    await tick();
    if (target?.isConnected && !target.matches(":disabled") && !document.querySelector("dialog[open]")) target.focus();
    else if (poolId && !document.querySelector("dialog[open]")) focusPool(poolId);
  }
  let continuation: { id: string; name: string; pool: string; preset: string } | undefined;
  async function setup(name: string) {
    const pool = draft?.pool;
    draft = undefined;
    await tick();
    if (pool && enabled) openSmart({ kind: "area", pool, folderName: name });
  }
  function remember(id: string, preset: string | null) {
    if (localStorage.getItem(pendingKey)) throw Error(t("ui-pools-pending-change"));
    localStorage.setItem(pendingKey, id);
    expired = false;
    // Keep only form coordinates. A new review never inherits consent or a plan.
    if (draft) {
      previous = { kind: draft.kind, pool: draft.pool?.pool, folder: draft.folder?.id, area: draft.area };
      try { sessionStorage.setItem(formKey, JSON.stringify({ id, form: previous })); } catch { /* Optional across reloads. */ }
    }
    if (draft?.kind === "area" && draft.pool && draft.folderName !== undefined && preset)
      continuation = { id, name: draft.folderName, pool: draft.pool.pool, preset };
    pending = id;
    terminal = "";
  }
  async function refresh(checkDisks = false) {
    const seq = ++revision;
    try {
      // Read operation first. The status that releases the guard must be
      // at least as recent as the observed terminal operation.
      const id = pending;
      const op = id ? await api.operation(id).catch(() => null) : null;
      const data = status(await api.smartPools());
      const running = await api.burnIns().then(list => list.filter(b => !b.finished).map(b => b.disk)).catch(() => null);
      const fresh = checkDisks && !data.activity ? await loadStorage() : null;
      if (seq !== revision) return false;
      burns = running;
      if (fresh) latest = fresh;
      smart = data;
      unavailable = false;
      if (data.activity) live = t("ui-pools-storage-change-in-progress");
      if (!data.activity) {
        live = items
          .map(
            (p) => (p.inventory?.name ?? p.pool) + " · " + (writable(p) ? t("ui-smart-pool-writable") : t("ui-pools-changes-blocked")+" " + p.recovery.reason),
          )
          .join(". ");
        if (pending) {
          if (pending !== id || !op || op.id !== id) return false;
          if (resolved(op, data)) {
            expired = op.error === "plan-expired";
            try {
              const saved = JSON.parse(sessionStorage.getItem(formKey) ?? "null");
              if (saved?.id === id) {
                if (expired) previous = saved.form;
                sessionStorage.removeItem(formKey);
              }
            } catch { /* The original ID still resolves independently. */ }
            terminal = expired ? t("ui-pools-this-plan-expired-nothing-was-changed") :
              op.state === "completed"
                ? t("ui-pools-change-completed")
                : op.state === "uncertain"
                  ? t("ui-pools-the-service-was-interrupted-check-recovery-before")
                  : describeOperationError(op.error, op.result);
            if (localStorage.getItem(pendingKey) === id) localStorage.removeItem(pendingKey);
            pending = localStorage.getItem(pendingKey) ?? "";
            onchanged();
            live = terminal + " " + live;
            if (continuation?.id === id) {
              const { pool: poolId, preset, name } = continuation;
              continuation = undefined;
              const pool = items.find((p) => p.pool === poolId);
              const area = pool?.inventory?.areas.find((a) => a.preset === preset);
              if (op.state === "completed" && area && pool && writable(pool))
                openSmart({ kind: "folder", pool, area: area.id, folderName: name });
            }
          }
        }
      }
      return !data.activity;
    } catch {
      if (seq === revision) {
        smart = null;
        unavailable = true;
      }
      return false;
    }
  }
  $effect(() => {
    initialStorage;
    latest = undefined;
  });
  onMount(() => {
    let timer: ReturnType<typeof setTimeout>;
    let stopped = false;
    const poll = async () => {
      await refresh(!!draft || !!pending || creating || replaceOpen || changeOpen || tab === "disks");
      if (!stopped) timer = setTimeout(poll, pending || smart?.activity ? 2000 : 8000);
    };
    void poll();
    const sync = (event: StorageEvent) => {
      if (event.key === pendingKey) {
        pending = localStorage.getItem(pendingKey) ?? "";
        void refresh(true);
      }
    };
    window.addEventListener("storage", sync);
    return () => {
      window.removeEventListener("storage", sync);
      stopped = true;
      revision++;
      clearTimeout(timer);
    };
  });
  const NAME = /^[a-z][a-z0-9_-]{0,31}$/;
  const empty = $derived(storage.disks.filter((d) => eligible(d)));

  // New pool.
  let creating = $state(false);
  let name = $state("");
  let kind = $state("zfs");
  let layout = $state("mirror");
  let chosen = $state<string[]>([]);
  let encryptPool = $state(false);
  let tpmAutoUnlock = $state(true);
  let encPassphrase = $state("");
  let prepId = $state("");
  let recoveryKey = $state("");
  let prepConfirmed = $state(false);
  let recoveryModalOpen = $state(false);
  let confirmLastTwo = $state("");
  let recoveryError = $state("");
  let preparingKey = $state(false);
  let confirmingKey = $state(false);
  const minimum: Record<string, number> = { single: 1, mirror: 2, raidz1: 3, raidz2: 4 };
  const layouts = $derived(
    (kind === "zfs" ? ["mirror", "raidz1", "raidz2", "single"] : ["mirror", "single"]).map((value) => ({
      value,
      label: t(`layout-${value}`),
    })),
  );
  $effect(() => {
    if (!layouts.some((l) => l.value === layout)) layout = "mirror";
  });
  $effect(() => {
    // When leaving a multi-disk layout, ask which disk to keep.
    if (layout === "single" && chosen.length > 1) chosen = [];
  });
  const disksOk = $derived(layout === "single" ? chosen.length === 1 : chosen.length >= minimum[layout]);
  function startPool() {
    name = storage.pools.length ? "" : "tank";
    kind = "zfs";
    layout = empty.length >= 2 ? "mirror" : "single";
    chosen = [];
    encryptPool = false;
    tpmAutoUnlock = true;
    encPassphrase = "";
    prepId = "";
    recoveryKey = "";
    prepConfirmed = false;
    confirmLastTwo = "";
    recoveryError = "";
    creating = true;
  }
  async function generateKey() {
    preparingKey = true;
    recoveryError = "";
    try {
      const res = await api.prepareEncryption(encPassphrase || undefined);
      prepId = res.prepId;
      recoveryKey = res.recoveryKey;
      prepConfirmed = false;
      confirmLastTwo = "";
      recoveryModalOpen = true;
    } catch (e) {
      showToast("error", describe(e));
    } finally {
      preparingKey = false;
    }
  }
  async function confirmKey() {
    if (!prepId || !confirmLastTwo.trim()) return;
    confirmingKey = true;
    recoveryError = "";
    try {
      await api.confirmEncryption(prepId, confirmLastTwo.trim());
      prepConfirmed = true;
      recoveryModalOpen = false;
      showToast("success", t("pool-recovery-confirmed"));
    } catch (e) {
      recoveryError = describe(e);
    } finally {
      confirmingKey = false;
    }
  }
  function copyRecoveryKey() {
    if (!recoveryKey) return;
    void navigator.clipboard?.writeText(recoveryKey);
    showToast("success", t("pool-recovery-copied"));
  }
  function downloadRecoveryKey() {
    if (!recoveryKey) return;
    const blob = new Blob([`enzimOS Server Pool Recovery Key (${name || "pool"})\n\n${recoveryKey}\n`], { type: "text/plain" });
    const url = URL.createObjectURL(blob);
    const a = document.createElement("a");
    a.href = url;
    a.download = `${name || "pool"}-recovery-key.txt`;
    a.click();
    URL.revokeObjectURL(url);
  }
  function toggle(id: string) {
    chosen = chosen.includes(id) ? chosen.filter((c) => c !== id) : [...chosen, id];
  }

  // New dataset.
  let datasetPool = $state<Pool | null>(null);
  let datasetOpen = $state(false);
  let quota = $state("");
  let datasetName = $state("");
  function startDataset(pool: Pool) {
    datasetPool = pool;
    datasetName = "";
    quota = "";
    datasetOpen = true;
  }
  // Parity for an adopted array.
  let parityPool = $state<Pool | null>(null);
  let parityOpen = $state(false);
  const healthTone = (h: string) => (h === "online" ? "success" : h === "degraded" || h === "locked" ? "warning" : "error");

  // Unlocking an encrypted array or pool after a start.
  let unlockPool = $state<Pool | null>(null);
  let unlockOpen = $state(false);
  let resealPool = $state<Pool | null>(null);
  let resealOpen = $state(false);
  const isLocked = (p: Pool) => Boolean(p.locked) || p.health === "locked";
  function lockReasonText(p: Pool): string {
    if (p.kind === "array") return t("pool-locked-hint", { name: p.name });
    const key = p.lockReason ? `pool-lock-reason-${p.lockReason}` : "pool-lock-reason-default";
    const resolved = t(key, { name: p.name });
    return resolved === key ? t("pool-lock-reason-default", { name: p.name }) : resolved;
  }

  // Replacing a missing or failing disk.
  let replacePool = $state<Pool | null>(null);
  let replaceOld = $state("");
  let replaceNew = $state("");
  let replaceOpen = $state(false);
  function startReplace(pool: Pool, old: string) {
    replacePool = pool;
    replaceOld = old;
    replaceNew = "";
    replaceOpen = true;
  }
  const member = (id: string) => storage.disks.find((d) => d.disk.id === id);
  const shortId = (id: string) => id.replace(/^(serial|wwn)-/, "");
  function memberTitle(id: string) {
    const d = member(id);
    return d ? `${d.disk.model || d.disk.name} · ${d.disk.serial}` : t("pool-disk-missing-title", { serial: shortId(id) });
  }
  function memberProblem(pool: Pool, id: string) {
    const d = member(id);
    const risk = t(pool.kind === "array" ? "pool-disk-risk-array" : "pool-disk-risk", { name: pool.name });
    if (!d) return `${t("pool-disk-missing")} ${risk}`;
    return `${[t(`health-${d.disk.health}`), ...d.disk.healthNotes].join(" · ")}. ${risk}`;
  }

  // Changing how a pool is built.
  let changePool = $state<Pool | null>(null);
  let changeMode = $state<ChangeMode>("cache");
  let changeTarget = $state("");
  let changeOpen = $state(false);
  let chooserOpen = $state(false);
  async function startChange(pool: Pool, mode: ChangeMode, target = "") {
    changePool = pool;
    changeMode = mode;
    changeTarget = target;
    chooserOpen = false;
    // The dialog mounts with the pool; it opens once it is there.
    await tick();
    changeOpen = true;
  }
  function choose(pool: Pool) {
    changePool = pool;
    chooserOpen = true;
  }
  const vdevDisks = (paths: string[]) =>
    paths.map((p) => storage.disks.find((d) => d.byId === p)).map((d, i) => (d ? `${d.disk.model || d.disk.name} (${bytes(d.disk.sizeBytes)})` : paths[i].split("/").pop())).join(", ");
  const vdevTitle = (kind: string, count: number) => t(`vdev-${kind}`, { count });
  // The disks that hold data: not a cache, special vdev or spare.
  const dataDisks = (pool: Pool) =>
    pool.vdevs.length ? pool.vdevs.filter((v) => v.role === "data").reduce((n, v) => n + v.disks.length, 0) : pool.disks.length;
  // What each pool offers in the chooser.
  function changes(pool: Pool): { mode: ChangeMode; icon: string; advanced?: boolean }[] {
    if (pool.kind === "array") return [];
    const zfs = pool.kind === "zfs";
    const data = pool.vdevs.filter((v) => v.role === "data");
    const oneVdev = data.length === 1;
    const attachable = zfs && oneVdev && (data[0].kind.startsWith("raidz") || data[0].kind === "disk" || data[0].kind === "mirror");
    return [
      ...(zfs ? [{ mode: "cache" as const, icon: "zap" }] : []),
      { mode: "space" as const, icon: "plus" },
      ...(attachable ? [{ mode: "attach" as const, icon: "hard-drive-upload" }] : []),
      ...(zfs && pool.layout !== "single" ? [{ mode: "upgrade" as const, icon: "arrow-right-left" }] : []),
      ...(zfs ? [{ mode: "special" as const, icon: "layers", advanced: true }] : []),
      { mode: "delete" as const, icon: "trash-2", advanced: true },
    ];
  }
  $effect(() => {
    if (preview === "encrypt-create") {
      untrack(() => {
        name = "vault";
        kind = "zfs";
        layout = "mirror";
        chosen = empty.slice(0, 2).map((d) => d.disk.id);
        encryptPool = true;
        tpmAutoUnlock = true;
        prepConfirmed = false;
        creating = true;
      });
      return;
    }
    if (preview === "encrypt-confirm") {
      untrack(() => {
        name = "vault";
        recoveryKey = "bcdefghj-klnrtuvb-cdefghjk-lnrtuvbc-defghjkl-nrtuvbcd-efghjkln-rtuvbcde";
        prepId = "preview";
        confirmLastTwo = "efghjkln-rtuvbcde";
        recoveryModalOpen = true;
      });
      return;
    }
    const first = untrack(() => storage.pools[0]);
    if (!preview || !first) return;
    untrack(() => (preview === "chooser" ? choose(first) : startChange(first, preview as ChangeMode)));
  });
  const attachMode = (pool: Pool) => {
    const data = pool.vdevs.filter((v) => v.role === "data");
    return data.length === 1 && data[0].kind.startsWith("raidz") ? "attach-raidz" : "attach-mirror";
  };

  // Scheduled checks.
  const schedules = ["daily", "weekly", "monthly", "off"].map((value) => ({ value, label: t(`check-schedule-${value}`) }));
  function checkStatus(check: PoolCheck): string {
    if (check.running) return t("check-running");
    const next = check.nextDue && check.schedule !== "off" ? t("check-next", { when: dueIn(Number(check.nextDue)) }) : "";
    if (!check.lastFinished) return [t("check-never"), next].filter(Boolean).join(" · ");
    const last = t(`check-last-${check.lastResult ?? "ok"}`, { when: relativeTime(Number(check.lastFinished)) });
    const detail = check.lastResult !== "ok" && check.detail ? (check.detail.split("\n").pop() ?? "").replace(/\.$/, "") : "";
    return [last, detail, next].filter(Boolean).join(" · ");
  }
  function dueIn(at: number): string {
    const days = Math.round((at - Date.now() / 1000) / 86400);
    return days <= 0 ? t("check-due-now") : t("check-due-days", { days });
  }
  async function quietly(operation: string, params: Record<string, unknown>, done: string) {
    try {
      const op = await api.plan(operation, params);
      const result = await finished(await api.submit(op.id, op.planSha256));
      if (result.state === "completed") showToast("success", done);
      else showToast("error", describeOperationError(result.error, result.result));
    } catch (e) {
      showToast("error", describe(e));
    }
    onchanged();
  }
</script>

<PageHeader title={t("pools-title")} description={t(smart?.supported?"smart-intro":"pools-description")}>
  {#snippet actions()}
    <Segmented
      label={t("pools-view")}
      bind:value={tab}
      options={[
        { value: "pools", label: t("pools-tab", { count: storage.pools.length+items.length }) },
        { value: "disks", label: t("disks-tab", { count: storage.disks.length }) },
      ]}
    />
    {#if tab === "pools"}
      <Button variant="primary" size="lg" icon="plus" disabled={!smart||!!smart.activity||!!pending||(!smart.supported&&!empty.length)} onclick={()=>{if(enabled){origin=document.activeElement as HTMLElement;choosing=true;}else startPool();}}>{t("pools-new")}</Button>
    {/if}
  {/snippet}
</PageHeader>

<div class="sr" role="status" aria-live="polite" aria-atomic="true">{live}</div>
{#if unavailable}<Section><Row icon="triangle-alert" title={t("ui-pools-smart-pools-couldn-t-be-checked")} subtitle={t("ui-pools-check-the-storage-service-and-disk")}>{#snippet trailing()}<Button onclick={()=>refresh(true)}>{t("ui-pools-retry")}</Button>{/snippet}</Row></Section>{/if}
{#if pending||smart?.activity}
  <Section><Row icon="clock" title={smart?.activity?t("ui-pools-change-in-progress"):t("ui-pools-checking-whether-the-change-started")} subtitle={smart?.activity?.progress || t("ui-pools-waiting-for-a-verified-result-do")+" "+pending} /></Section>
{:else if terminal}<Section><Row icon="info" title={terminal}>{#snippet trailing()}{#if expired}<Button disabled={!enabled} onclick={again}>{t("ui-pools-review-again")}</Button>{/if}{/snippet}</Row></Section>{/if}
<Dialog bind:open={choosing} title={t("pools-new")}>
  <Row title={t("ui-smart-pool-smart-pool")} subtitle={t("ui-pools-choose-protection-for-each-folder")} icon="layers" onclick={()=>{choosing=false;openSmart({kind:"create"})}}/>
  <Row title={t("ui-pools-classic-pool")} subtitle={t("ui-pools-use-one-layout-for-the-whole")} icon="database" onclick={()=>{choosing=false;startPool()}}/>
  <Row title={t("ui-pools-import-smart-pool")} subtitle={t("ui-pools-verify-an-existing-recovery-kit")} icon="folder" onclick={()=>{choosing=false;openSmart({kind:"import"})}}/>
  {#snippet actions()}<Button autofocus onclick={()=>choosing=false}>{t("cancel")}</Button>{/snippet}
</Dialog>
{#if draft}
  <SmartChange {draft} {accounts} {stamp} disks={storage.disks} current={items.find(p=>p.pool===draft?.pool?.pool)} {enabled} {refresh} {remember} {setup} close={closeSmart}/>
{/if}
{#if tab === "pools"}
  {#each items as item (item.pool)}
    <SmartPool pool={item} storageDisks={storage.disks} hostBudget={smart?.hostBudget ?? null} {enabled} change={openSmart} {refresh}/>
  {/each}
{/if}
{#if tab === "disks"}
  <Disks {storage} {onchanged} open={openDisk} />
{:else}
{#if storage.pools.length === 0 && !items.length && smart && !smart.activity}
  <Section>
    <Row icon="database" title={t("pools-none")} subtitle={empty.length ? t("pools-none-hint", { count: empty.length }) : t("pools-none-no-disks")} />
  </Section>
{/if}

{#each storage.pools as pool (pool.name)}
  <Section title={pool.name} description={t("pool-summary", { kind: t(`kind-${pool.kind}`), layout: t(`layout-${pool.layout}`), disks: dataDisks(pool) })}>
    <Row icon="database" title={isLocked(pool) ? t("pool-size-locked") : t("pool-usage", { used: bytes(pool.usedBytes), size: bytes(pool.sizeBytes) })} subtitle={pool.path}>
      {#snippet trailing()}
        {#if pool.encrypted}
          <Badge>{t("pool-encrypted-badge")}</Badge>
        {/if}
        {#if isLocked(pool)}
          <Badge tone="warning">{t("health-pool-locked")}</Badge>
        {:else if pool.parity?.mode === "none" && pool.health === "online"}
          <Badge tone="warning">{t("array-unprotected")}</Badge>
        {:else}
          <Badge tone={healthTone(pool.health)}>{t(`health-pool-${pool.health}`)}</Badge>
        {/if}
      {/snippet}
    </Row>
    {#if !isLocked(pool)}<div class="meter"><Meter label={pool.name} value={pool.usedBytes} max={Math.max(pool.sizeBytes, 1)} /></div>{/if}
    {#if pool.activity}
      <Row icon="refresh-cw" title={t("pool-activity")} subtitle={pool.activity} />
    {/if}
    {#each pool.vdevs as vdev (vdev.name)}
      <Row
        icon={vdev.role === "cache" ? "zap" : vdev.role === "special" ? "layers" : "hard-drive"}
        title={t(`vdev-role-${vdev.role}`, { kind: vdevTitle(vdev.kind, vdev.disks.length) })}
        subtitle={vdevDisks(vdev.disks)}
      >
        {#snippet trailing()}
          {#if vdev.role === "cache"}
            {@const disk = storage.disks.find((d) => d.byId === vdev.disks[0])}
            {#if disk}<Button onclick={() => startChange(pool, "remove-cache", disk.disk.id)}>{t("pool-cache-remove")}</Button>{/if}
          {/if}
        {/snippet}
      </Row>
    {/each}
    {#if isLocked(pool)}
      <Row icon="lock" title={t("pool-locked")} subtitle={lockReasonText(pool)}>
        {#snippet trailing()}
          {#if pool.encrypted && pool.kind !== "array"}
            <Button variant="ghost" onclick={() => { resealPool = pool; resealOpen = true; }}>{t("pool-reseal-tpm")}</Button>
          {/if}
          <Button variant="primary" onclick={() => { unlockPool = pool; unlockOpen = true; }}>{t("pool-unlock")}</Button>
        {/snippet}
      </Row>
    {/if}
    {#each pool.replaceable as id (id)}
      <Row title={memberTitle(id)} subtitle={memberProblem(pool, id)}>
        {#snippet leading()}<span class="bad-icon"><Icon name="triangle-alert" size={18} /></span>{/snippet}
        {#snippet trailing()}<Button variant="primary" icon="arrow-right-left" onclick={() => startReplace(pool, id)}>{t("pool-replace")}</Button>{/snippet}
      </Row>
    {/each}
    {#if pool.health === "degraded" && pool.replaceable.length === 0}
      <Row title={t("pool-degraded-unprotected")} subtitle={t("pool-degraded-unprotected-hint")}>
        {#snippet leading()}<span class="bad-icon"><Icon name="triangle-alert" size={18} /></span>{/snippet}
      </Row>
    {/if}
    {#if pool.parity?.mode === "none"}
      <Row title={t("array-no-parity")} subtitle={t("array-no-parity-hint")}>
        {#snippet leading()}<span class="warn-icon"><Icon name="triangle-alert" size={18} /></span>{/snippet}
        {#snippet trailing()}
          {#if pool.parity?.disk}<Button onclick={() => { parityPool = pool; parityOpen = true; }}>{t("array-parity-setup")}</Button>{/if}
        {/snippet}
      </Row>
    {:else if pool.parity?.mode === "snapraid"}
      <Row
        icon="shield"
        title={t("array-parity-snapraid")}
        subtitle={pool.parity.lastSync ? t("array-parity-synced", { when: relativeTime(Number(pool.parity.lastSync)) }) : t("array-parity-not-synced")}
      />
    {/if}
    {#if pool.checks.length}<p class="group">{t("pool-checks")}</p>{/if}
    {#each pool.checks as check (check.kind)}
      {@const tone = check.running ? "" : check.lastResult === "failed" ? "bad-icon" : check.lastResult === "repaired" ? "warn-icon" : "plain-icon"}
      <Row title={t(`check-${check.kind}`)} subtitle={checkStatus(check)}>
        {#snippet leading()}<span class={tone}><Icon name={check.kind === "sync" ? "refresh-cw" : "scan-search"} size={18} /></span>{/snippet}
        {#snippet trailing()}
          <Select
            label={t("check-schedule", { check: t(`check-${check.kind}`) })}
            value={check.schedule}
            options={schedules}
            onchange={(schedule) => quietly("pool-check-set", { pool: pool.name, kind: check.kind, schedule }, t("check-schedule-saved"))}
          />
          {#if pool.health === "online"}
            <Button disabled={check.running} onclick={() => quietly("pool-check-run", { pool: pool.name, kind: check.kind }, t("check-started"))}>{t("check-now")}</Button>
          {/if}
        {/snippet}
      </Row>
    {/each}
    {#if pool.datasets.length}<p class="group">{t("pool-datasets")}</p>{/if}
    {#each pool.datasets as dataset (dataset.name)}
      <Row icon="folder" title={dataset.name.split("/").slice(1).join("/")} subtitle={dataset.path}>
        {#snippet trailing()}{dataset.usedBytes ? bytes(dataset.usedBytes) : ""}
          {#if pool.kind !== "array" && !isLocked(pool) && dataset.name.split("/").length === 2}
            <DatasetActions dataset={dataset.name} zfs={pool.kind==="zfs"} {onchanged}/>
          {/if}
        {/snippet}
      </Row>
    {/each}
    {#if !isLocked(pool)}
      {#if pool.health === "online" && !pool.datasets.length}
        <Row icon="folder" title={t("pool-datasets")} subtitle={t("dataset-hint")} />
      {/if}
      <div class="footer">
        {#if openShares && pool.health === "online" && pool.datasets.length && !storage.shares.length}
          <Button icon="share-2" onclick={openShares}>{t("pool-open-shares")}</Button>
        {/if}
        <Button variant="ghost" icon="plus" onclick={() => startDataset(pool)}>{t("dataset-new")}</Button>
        {#if changes(pool).length}<Button variant="ghost" icon="sliders-horizontal" onclick={() => choose(pool)}>{t("pool-change")}</Button>{/if}
      </div>
    {/if}
  </Section>
{/each}
{/if}

<ChangeDialog
  bind:open={creating} guard={stamp}
  title={t("pools-new")}
  reviewTitle={t("pool-review-title", { count: chosen.length, name })}
  confirm={t("pool-create-confirm", { count: chosen.length })}
  destructive
  done={t("pool-created", { name })}
  request={() => (NAME.test(name) && disksOk && chosen.every(id=>empty.some(d=>d.disk.id===id)) && (!encryptPool || (Boolean(prepId) && prepConfirmed)) ? { operation: "pool-create", params: { kind, name, layout, disks: chosen, ...(encryptPool ? { encrypted: true, tpmAutoUnlock, prepId } : {}) } } : null)}
  ondone={onchanged}
>
  {#snippet form()}
    <div class="form">
      <TextField label={t("pool-name")} bind:value={name} hint={t("name-hint")} error={name && !NAME.test(name) ? t("name-invalid") : undefined} />
      <div class="line"><span>{t("pool-filesystem")}</span><Segmented label={t("pool-filesystem")} bind:value={kind} options={[{ value: "zfs", label: "ZFS" }, { value: "btrfs", label: "btrfs" }]} /></div>
      <div class="line"><span>{t("pool-layout")}</span><Select label={t("pool-layout")} bind:value={layout} options={layouts} /></div>
      <p class="hint">{t(`layout-${layout}-hint`)}</p>
      <div class="enc-box">
        <label class="enc-toggle">
          <input type="checkbox" bind:checked={encryptPool} onchange={() => { prepId = ""; recoveryKey = ""; prepConfirmed = false; }} />
          <span>{t("pool-encrypt")}</span>
        </label>
        <p class="enc-hint">{t("pool-encrypt-hint")}</p>
        {#if encryptPool}
          <label class="enc-toggle">
            <input type="checkbox" bind:checked={tpmAutoUnlock} />
            <span>{t("pool-tpm-auto")}</span>
          </label>
          <p class="enc-notice">{t("pool-tpm-boundary")}</p>
          <TextField label={t("pool-passphrase-optional")} type="password" bind:value={encPassphrase} hint={t("pool-passphrase-hint")} />
          <div class="enc-key-row">
            {#if prepConfirmed}
              <Badge tone="success">{t("pool-recovery-confirmed")}</Badge>
              <Button variant="ghost" disabled={preparingKey} onclick={generateKey}>{t("pool-recovery-generate")}</Button>
            {:else}
              <Button variant="primary" disabled={preparingKey} onclick={generateKey}>{t("pool-recovery-generate")}</Button>
            {/if}
          </div>
        {/if}
      </div>
      <fieldset>
        <legend>{t("pool-disks", { count: minimum[layout] })}</legend>
        {#if !empty.length}<p>{t("ops-no-disks")}</p>{/if}
        {#each empty as d (d.disk.id)}
          <label class="disk">
            {#if layout === "single"}
              <input type="radio" name="pool-disk" checked={chosen[0] === d.disk.id} onchange={() => chosen = [d.disk.id]} />
            {:else}
              <input type="checkbox" checked={chosen.includes(d.disk.id)} onchange={() => toggle(d.disk.id)} />
            {/if}
            <span class="model">{d.disk.model || d.disk.name}</span>
            <span class="detail">{bytes(d.disk.sizeBytes)}{#if transportName(d.disk.transport)} · {transportName(d.disk.transport)}{/if} · {d.disk.serial} · {d.disk.id}</span>
          </label>
        {/each}
      </fieldset>
    </div>
  {/snippet}
</ChangeDialog>

<ChangeDialog
  bind:open={datasetOpen}
  title={t("dataset-new-in", { pool: datasetPool?.name ?? "" })}
  confirm={t("dataset-create-confirm")}
  done={t("dataset-created", { name: datasetName })}
  request={() => (datasetPool && NAME.test(datasetName) && (!quota || (/^[1-9]\d*$/.test(quota) && Number(quota)<=1048576)) ? { operation: "dataset-create", params: { pool: datasetPool.name, name: datasetName, ...(quota ? {quotaGiB:Number(quota)} : {}) } } : null)}
  ondone={onchanged}
>
  {#snippet form()}
    <div class="form">
      <TextField label={t("dataset-name")} bind:value={datasetName} hint={t("dataset-hint")} error={datasetName && !NAME.test(datasetName) ? t("name-invalid") : undefined} />
      {#if datasetPool?.kind === "zfs"}
        <TextField label={t("ui-pools-dataset-quota-in-gib-optional")} bind:value={quota} hint={t("ui-pools-includes-snapshots-replication-requires-a-finite")} error={quota && (!/^[1-9]\d*$/.test(quota) || Number(quota)>1048576) ? "Enter a whole number from 1 to 1048576." : undefined} />
      {/if}
    </div>
  {/snippet}
</ChangeDialog>

<ChangeDialog
  bind:open={parityOpen}
  title={t("array-parity-title", { name: parityPool?.name ?? "" })}
  reviewTitle={t("array-parity-review", { name: parityPool?.name ?? "" })}
  confirm={t("array-parity-confirm")}
  destructive
  done={t("array-parity-done", { name: parityPool?.name ?? "" })}
  request={() => (parityPool ? { operation: "array-parity", params: { pool: parityPool.name, mode: "snapraid" } } : null)}
  ondone={onchanged}
>
  {#snippet form()}
    <div class="form"><p class="intro">{t("array-parity-intro")}</p></div>
  {/snippet}
</ChangeDialog>

<UnlockDialog
  bind:open={unlockOpen}
  title={t("pool-unlock-title", { name: unlockPool?.name ?? "" })}
  body={unlockPool?.encrypted && unlockPool?.kind !== "array" ? t("pool-unlock-encrypted-body") : t("pool-unlock-body")}
  confirm={t("pool-unlock-confirm")}
  unlock={(secret) => (unlockPool?.encrypted && unlockPool?.kind !== "array" ? api.unlockEncryptedPool(unlockPool.name, secret) : api.unlockPool(unlockPool?.name ?? "", secret))}
  ondone={onchanged}
/>

<UnlockDialog
  bind:open={resealOpen}
  title={t("pool-reseal-title", { name: resealPool?.name ?? "" })}
  body={t("pool-reseal-body")}
  confirm={t("pool-reseal-confirm")}
  unlock={(recoveryKey) => api.resealPoolTpm(resealPool?.name ?? "", recoveryKey)}
  ondone={() => { showToast("success", t("pool-reseal-done", { name: resealPool?.name ?? "" })); onchanged(); }}
/>

<Dialog bind:open={recoveryModalOpen} wide title={t("pool-recovery-title")}>
  <div class="form">
    <p class="enc-warning">{t("pool-recovery-warning")}</p>
    <div class="recovery-key-box">
      <code>{recoveryKey}</code>
    </div>
    <div class="enc-key-row">
      <Button variant="ghost" icon="copy" onclick={copyRecoveryKey}>{t("pool-recovery-copy")}</Button>
      <Button variant="ghost" icon="download" onclick={downloadRecoveryKey}>{t("pool-recovery-download")}</Button>
    </div>
    <TextField
      label={t("pool-recovery-confirm-label")}
      bind:value={confirmLastTwo}
      hint={t("pool-recovery-confirm-hint")}
      error={recoveryError || undefined}
    />
  </div>
  {#snippet actions()}
    <Button onclick={() => (recoveryModalOpen = false)}>{t("cancel")}</Button>
    <Button variant="primary" disabled={confirmingKey || !confirmLastTwo.trim()} onclick={confirmKey}>{t("pool-recovery-confirm-btn")}</Button>
  {/snippet}
</Dialog>

<ChangeDialog
  bind:open={replaceOpen} guard={stamp}
  title={t("pool-replace-title", { name: replacePool?.name ?? "" })}
  reviewTitle={t("pool-replace-review", { name: replacePool?.name ?? "" })}
  confirm={t("pool-replace-confirm")}
  destructive
  done={t("pool-replaced", { name: replacePool?.name ?? "" })}
  request={() => (replacePool && replaceOld && empty.some(d=>d.disk.id===replaceNew) ? { operation: "disk-replace", params: { pool: replacePool.name, old: replaceOld, new: replaceNew } } : null)}
  ondone={onchanged}
>
  {#snippet form()}
    <div class="form">
      <p class="intro">{t(replacePool?.kind === "array" ? "pool-replace-intro-array" : "pool-replace-intro", { old: memberTitle(replaceOld) })}</p>
      <fieldset>
        <legend>{t("pool-replace-with")}</legend>
        {#if !empty.length}<p>{t("ops-no-disks")}</p>{/if}
        {#each empty as d (d.disk.id)}
          <label class="disk">
            <input type="radio" name="replace-new" value={d.disk.id} bind:group={replaceNew} />
            <span class="model">{d.disk.model || d.disk.name}</span>
            <span class="detail">{bytes(d.disk.sizeBytes)} · {transportName(d.disk.transport)} · {d.disk.serial} · {d.disk.id}</span>
          </label>
        {:else}
          <p class="hint-text">{t("pool-replace-no-disk")}</p>
        {/each}
      </fieldset>
    </div>
  {/snippet}
</ChangeDialog>

<Dialog bind:open={chooserOpen} title={t("pool-change-title", { name: changePool?.name ?? "" })}>
  {#if changePool}
    {@const pool = changePool}
    <div class="choices">
      {#each changes(pool) as c, i (c.mode)}
        {#if c.mode === "delete"}<hr />{:else if c.advanced && !changes(pool)[i - 1]?.advanced}<p class="group">{t("pool-change-advanced")}</p>{/if}
        <div class:danger={c.mode === "delete"}>
          <Row
            icon={c.icon}
            title={t(c.mode === "attach" ? `pool-change-${attachMode(pool)}` : `pool-change-${c.mode}`)}
            subtitle={t(c.mode === "attach" ? `pool-change-${attachMode(pool)}-why` : `pool-change-${c.mode}-why`)}
            onclick={() => startChange(pool, c.mode)}
          />
        </div>
      {/each}
    </div>
  {/if}
  {#snippet actions()}<Button autofocus onclick={() => (chooserOpen = false)}>{t("close")}</Button>{/snippet}
</Dialog>

{#if changePool}
  <PoolChange bind:open={changeOpen} mode={changeMode} pool={changePool} {storage} target={changeTarget} {onchanged} />
{/if}

<style>
  .sr{position:absolute;width:1px;height:1px;overflow:hidden;clip-path:inset(50%)}
  .choices { margin: 0 calc(var(--enz-space-5) * -1); }
  .choices hr { margin: var(--enz-space-3) var(--enz-space-5); border: 0; border-top: var(--enz-stroke-hairline) solid var(--enz-border); }
  .danger :global(.title), .danger :global(.leading) { color: var(--enz-error); }
  .bad-icon { display: flex; justify-content: center; width: 24px; color: var(--enz-error); }
  .plain-icon, .warn-icon { display: flex; justify-content: center; width: 24px; }
  .warn-icon { color: var(--enz-tone-warning-fg); }
  .plain-icon { color: var(--enz-text); }
  .group { margin: var(--enz-space-4) var(--enz-space-5) var(--enz-space-1); font-size: var(--enz-text-footnote); font-weight: var(--enz-weight-medium); color: var(--enz-text-muted); }
  .hint-text { margin: 0; color: var(--enz-text-muted); }
  .intro { margin: 0; color: var(--enz-text-muted); }
  .meter { padding: 0 var(--enz-space-5) var(--enz-space-3) calc(var(--enz-space-5) * 2 + 24px); }
  .footer { display: flex; justify-content: flex-end; padding: var(--enz-space-2) var(--enz-space-5) 0 0; }
  .form { display: flex; flex-direction: column; gap: var(--enz-space-6); color: var(--enz-text); }
  .line { display: flex; align-items: center; justify-content: space-between; gap: var(--enz-space-6); }
  .hint { margin: calc(var(--enz-space-4) * -1) 0 0; font-size: var(--enz-text-footnote); color: var(--enz-text-muted); }
  fieldset { border: 0; margin: 0; padding: 0; display: flex; flex-direction: column; gap: var(--enz-space-3); }
  legend { font-size: var(--enz-text-footnote); font-weight: var(--enz-weight-medium); color: var(--enz-text-muted); margin-bottom: var(--enz-space-3); }
  .disk { display: grid; grid-template-columns: auto 1fr; column-gap: var(--enz-space-4); align-items: center; padding: var(--enz-space-3) var(--enz-space-4); border-radius: var(--enz-shape-row); background: var(--enz-surface); cursor: pointer; }
  .disk input { accent-color: var(--enz-accent); width: 16px; height: 16px; margin: 0; }
  .disk .detail { grid-column: 2; font-size: var(--enz-text-label); color: var(--enz-text-muted); }
  .enc-box { display: flex; flex-direction: column; gap: var(--enz-space-3); padding: var(--enz-space-4); border-radius: var(--enz-shape-row); background: var(--enz-surface); border: var(--enz-stroke-hairline) solid var(--enz-border); }
  .enc-toggle { display: flex; align-items: center; gap: var(--enz-space-3); font-weight: var(--enz-weight-medium); cursor: pointer; }
  .enc-toggle input { accent-color: var(--enz-accent); width: 16px; height: 16px; margin: 0; }
  .enc-hint, .enc-notice { margin: 0; font-size: var(--enz-text-footnote); color: var(--enz-text-muted); }
  .enc-notice { padding: var(--enz-space-3); border-radius: var(--enz-shape-row); background: var(--enz-tone-warning-bg, var(--enz-surface-raised)); color: var(--enz-text); border-left: 3px solid var(--enz-tone-warning-fg); }
  .enc-warning { margin: 0; padding: var(--enz-space-3) var(--enz-space-4); border-radius: var(--enz-shape-row); background: var(--enz-tone-warning-bg, var(--enz-surface-raised)); color: var(--enz-text); border-left: 3px solid var(--enz-tone-warning-fg); font-size: var(--enz-text-footnote); }
  .enc-key-row { display: flex; align-items: center; gap: var(--enz-space-3); flex-wrap: wrap; }
  .recovery-key-box { padding: var(--enz-space-4); border-radius: var(--enz-shape-row); background: var(--enz-surface); border: var(--enz-stroke-hairline) solid var(--enz-border); font-family: ui-monospace, SFMono-Regular, Menlo, monospace; font-size: 0.95rem; letter-spacing: 0.04em; word-break: break-all; user-select: all; }
</style>
