<script lang="ts">
  import { onAssistantChange } from "../../lib/assistant/changes";
  import { displayedPoolHealth, eligibleReplacementDisks } from "../../lib/storage/pools";
  import { lastUsed, olderCopy, olderState } from "../../lib/storage/older";
  import { shareableDataset } from "../../lib/storage/shares";
  import DatasetActions from "../../lib/storage/DatasetActions.svelte";
  import MemberDisks from "../../lib/storage/MemberDisks.svelte";
  import { standingOf, type DiskEntry } from "../../lib/storage/standing";
  import DriveIcon from "../../lib/storage/DriveIcon.svelte";
  import { driveName, driveTag } from "../../lib/storage/drives";
  import { diskReadings } from "../../lib/storage/pools";
  import SmartPool from "./SmartPool.svelte";
  import SmartChange from "../../lib/storage/SmartChange.svelte";
  import DiskInspector from "../../lib/storage/DiskInspector.svelte";
  import DiskDetails from "../../lib/storage/DiskDetails.svelte";
  import Mounts from "./Mounts.svelte";
  import type { Account } from "../../lib/api/generated/Account";
  import {
    status,
    takesDisk,
    writable,
    networkFoldersOpening,
    destroyable,
    interruption,
    resolved,
    eligible,
    protect,
    stable,
    nameOf,
    opening, startsNow,
    recoveryFolders,
    type Status,
    type Draft,
    type Pool as SmartPoolEntry,
    distinctId,
  } from "../../lib/storage/smart";
  import {
    classicCapacitySegments,
    classicNeedsAttention,
    silentMember,
    classicRebuildInfo,
    diskNeedsAttention,
    filterClassicPools,
    filterDisks,
    filterSmartPools,
    formatDiskSlot,
    isPoolClosed,
    isPoolLocked,
    reopeningFolders, smartNeedsAttention,
    smartRebuildInfo,
    type DiskFilter,
    type PoolFilter,
  } from "../../lib/storage/pools";
  import { onMount, tick, untrack } from "svelte";
  import type { Pool } from "../../lib/api/generated/Pool";
  import type { StorageDisk } from "../../lib/api/generated/StorageDisk";
  import type { StorageOverview } from "../../lib/api/generated/StorageOverview";
  import type { PoolCheck } from "../../lib/api/generated/PoolCheck";
  import { api, ApiFailure, runPlanned, type BurnIn, type SnapshotWithSize } from "../../lib/api/client";
  import { describe, describeOperationError } from "../../lib/errors";
  import { poolAnswers, type Answer } from "../../lib/storage/answer";
  import UnlockDialog from "../../lib/storage/UnlockDialog.svelte";
  import PoolKeys from "../../lib/storage/PoolKeys.svelte";
  import { bytes, relativeTime } from "../../lib/format";
  import { t } from "../../lib/i18n";
  import ChangeDialog from "../../lib/storage/ChangeDialog.svelte";
  import type { Had } from "../../lib/backups/bring";
  import { diskState, roleLabel, transportName } from "../../lib/storage/roles";
  import PoolChange, { type Mode as ChangeMode } from "../../lib/storage/PoolChange.svelte";
  import {
    Badge,
    Button,
    Dialog,
    Icon,
    Meter,
    ProblemBox,
    Row,
    SearchField,
    Segmented,
    Select,
    SplitView,
    TextField,
    showToast,
  } from "../../lib/ui";

  let {
    storage: initialStorage,
    recipient,
    loadAccounts = api.accounts,
    accounts,
    loadStorage,
    onchanged,
    openShares,
    openBackups,
    openInstalled,
    openApps,
    openVms,
    tab = $bindable("pools"),
    preview,
    openDisk,
    openPool,
    openFolder = $bindable(),
  }: {
    storage: StorageOverview;
    recipient: string;
    accounts: Account[];
    loadAccounts?: typeof api.accounts;
    loadStorage: typeof api.storage;
    onchanged: () => void;
    openShares?: () => void;
    openBackups?: () => void;
    openInstalled?: () => void;
    openApps?: () => void;
    openVms?: () => void;
    tab?: string;
    preview?: string;
    openDisk?: string;
    /** The pool to show; a new object shows it again. */
    openPool?: { name: string };
    openFolder?: { pool: string; folder: string; people?: Had[] };
  } = $props();

  let smart = $state<Status | null>(null);
  let unavailable = $state(false);
  let answer = $state<Answer>("fresh");
  const answered = poolAnswers();
  const busy = $derived(answer === "busy");
  const late = $derived(answer === "late");
  const starting = $derived(answer === "starting");
  const offline = $derived(answer === "offline");
  let revision = 0;
  let timer: ReturnType<typeof setTimeout> | undefined;
  let waiting: ReturnType<typeof setInterval> | undefined;
  let latest = $state<StorageOverview>();
  let draft = $state<Draft>();
  let people = $state<Promise<Account[]>>();
  let shareAccounts = $state<Account[]>();
  $effect(() => {
    let current = true;
    void loadAccounts().then((loaded) => {
      if (current) shareAccounts = loaded;
    }).catch(() => {
      // Until the accounts are available, use the server's issued grants.
    });
    return () => { current = false; };
  });
  let choosing = $state(false);
  const pendingKey = location.pathname.endsWith("/demo.html") ? "smart-pending-demo" : "smart-pending";
  let pending = $state(localStorage.getItem(pendingKey) ?? "");
  let waitingReplacement = $state("");
  let waitingPool = $state("");
  let waitingStep = $state("");
  const fillsDisk = ["smart-pool-disk-replace", "smart-pool-disk-rejoin", "smart-pool-job-control"];
  const parkedKey = pendingKey + "-waiting";
  const formKey = pendingKey + "-form";
  let expired = $state(false);
  let burnIns = $state<BurnIn[] | null>(null);
  let previous: { kind: string; pool?: string; folder?: string; area?: string } | undefined;

  let query = $state("");
  let poolFilter = $state<PoolFilter>("all");
  let diskFilter = $state<DiskFilter>("all");
  let selectedKey = $state<string>("");
  let userSelected = $state(false);
  let selectedDiskId = $state<string>("");
  let mobileDiskDetail = $state(false);
  let activeTab = $state<"overview" | "disks" | "folders" | "details">("overview");
  let rebuildOpen = $state(false);
  let smartDiskModal = $state<StorageDisk | null>(null);
  let smartDiskModalOpen = $state(false);

  const burns = $derived(burnIns ? burnIns.filter((b) => !b.finished).map((b) => b.disk) : null);
  const burnInOf = (id: string) => burnIns?.find((b) => b.disk === id);

  function again() {
    const pool = items.find((p) => p.pool === previous?.pool);
    const folder = pool?.inventory?.folders.find((f) => f.id === previous?.folder);
    expired = false;
    terminal = "";
    if (
      previous &&
      (!previous.pool ||
        (pool &&
          (writable(pool) || pool.recovery.action === previous.kind || (previous.kind === "add" && takesDisk(pool)) || (previous.kind === "destroy" && destroyable(pool))) &&
          (!previous.folder || folder) &&
          (!previous.area || pool.inventory?.areas.some((a) => a.id === previous?.area))))
    ) {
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
  let deleted = $state("");
  const storage = $derived({
    ...raw,
    pools: raw.pools.filter((p) => p.name !== deleted),
    disks: protect(raw.disks.map((d) => ({ ...d, disk: diskReadings(d.disk) })), smart, t).map((d) =>
      d.role.kind === "empty" && (!burns || burns.includes(d.disk.id))
        ? {
            ...d,
            role: {
              kind: "inUse" as const,
              reason: burns ? t("ui-pools-burn-in-in-progress") : t("ui-pools-checking-burn-in-status"),
            },
          }
        : d,
    ),
  });
  const stamp = $derived(
    JSON.stringify(raw.disks.map(stable).sort((a, b) => String(a[0]).localeCompare(String(b[0])))),
  );
  const items = $derived(
    (smart?.pools ?? [])
      .filter((p) => p.recordState !== "destroyed" || p.job)
      .sort((a, b) => Number(a.recovery.action === "none") - Number(b.recovery.action === "none")),
  );
  const checks = $derived(items.filter((p) => p.fileCheck));
  const followingCheck = $derived(!!pending && waitingStep === "smart-pool-scrub" && checks.some((p) => p.pool === waitingPool));
  const problem = $derived(
    starting ? t("storage-starting") : busy ? t("ui-pools-busy") : late ? t("storage-late") : offline ? t("storage-offline") : t("ui-pools-smart-pools-couldn-t-be-checked"),
  );
  const problemHint = $derived(
    starting
      ? t("storage-updates-itself")
      : busy || offline
        ? t("ui-pools-busy-hint")
        : late
          ? t("storage-late-known")
          : t("ui-pools-check-the-storage-service-and-disk"),
  );
  const waitingHere = $derived(!!pending && pending === waitingReplacement);
  const free = $derived(smart?.supported === true && !smart.activity && (!pending || waitingHere) && !unavailable);
  const enabled = $derived(free && !(waitingHere && selectedKey === "smart:" + waitingPool));

  let origin: HTMLElement | null = null;
  function openSmart(next: Draft) {
    if (!(next.pool ? enabled : free)) return;
    const active = document.activeElement;
    if (active instanceof HTMLElement && active !== document.body && !active.closest("dialog")) origin = active;
    people = ["share", "owners"].includes(next.kind) ? loadAccounts() : undefined;
    draft = next;
  }
  async function closeSmart() {
    const target = origin,
      poolId = draft?.pool?.pool;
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
  let followed = "";
  function remember(id: string, preset: string | null) {
    const active = localStorage.getItem(pendingKey);
    if (active) {
      if (active !== waitingReplacement || localStorage.getItem(parkedKey)) throw Error(t("ui-pools-pending-change"));
      localStorage.setItem(parkedKey, active);
    }
    localStorage.setItem(pendingKey, id);
    followed = draft && ["create", "folder", "share", "delete"].includes(draft.kind) ? id : "";
    expired = false;
    if (draft) {
      previous = { kind: draft.kind, pool: draft.pool?.pool, folder: draft.folder?.id, area: draft.area };
      try {
        sessionStorage.setItem(formKey, JSON.stringify({ id, form: previous }));
      } catch {
      }
    }
    if (draft?.kind === "area" && draft.pool && draft.folderName !== undefined && preset)
      continuation = { id, name: draft.folderName, pool: draft.pool.pool, preset };
    pending = id;
    terminal = "";
  }
  function forget(id: string) {
    if (localStorage.getItem(pendingKey) === id) {
      const parked = localStorage.getItem(parkedKey);
      if (parked) {
        localStorage.setItem(pendingKey, parked);
        localStorage.removeItem(parkedKey);
      } else localStorage.removeItem(pendingKey);
    }
    pending = localStorage.getItem(pendingKey) ?? "";
    onchanged();
  }
  async function refresh(checkDisks = false) {
    const seq = ++revision;
    let followAgain = false;
    clearTimeout(timer);
    clearInterval(waiting);
    // Like Overview, count unanswered requests even when fetch never settles.
    waiting = setInterval(() => {
      unavailable = true;
      answer = answered(undefined, true);
    }, 20_000);
    try {
      const id = pending;
      let gone = false;
      const op = id
        ? await api.operation(id, id === followed).catch((e) => {
            gone = e instanceof ApiFailure && e.code === "not-found";
            return null;
          })
        : null;
      if (seq === revision && op) {
        followAgain = id === followed && (op.state === "running" || op.state === "queued");
        waitingPool = (op.plan.params as { pool?: string } | undefined)?.pool ?? "";
      }
      const data = status(await api.smartPools());
      // Under load the disk list takes seconds or fails. The pools need not wait for it.
      if (seq === revision) {
        // The server names no activity while a disk is being filled. Only its own pool is busy then.
        if (op) {
          const waits = op.progress === "waiting-for-replacement";
          waitingStep = waits ? op.progress : op.operation;
          waitingReplacement = op.state === "running" && fillsDisk.includes(op.operation) &&
            (waits || (data.busy ? waitingReplacement === id : !data.activity)) ? id : "";
        }
        if (data.busy) answer = answered(undefined, true);
        smart = data.activity && data.pools.length === 0 && smart?.pools.length
          ? { ...data, pools: smart.pools }
          : data;
        live = data.activity ? t("ui-pools-storage-change-in-progress") : items
            .map(
              (p) =>
                nameOf(p, t("smart-unnamed-pool")) +
                " · " +
                (opening(p) ? t("backups-preparing")
                  : !writable(p) ? t("ui-pools-changes-blocked") + " " + p.recovery.reason
                  : smartNeedsAttention(p) ? t("health-attention")
                  : networkFoldersOpening(p, shareAccounts) ? t("smart-network-folders-opening")
                  : reopeningFolders(p) ? t("smart-reopening")
                  : t("ui-smart-pool-writable")),
            )
            .join(". ");
      }
      const allBurns = id && id === followed ? burnIns : await api.burnIns().catch(() => null);
      const folderChange = op && ["smart-folder-share", "smart-folder-create", "smart-folder-delete"].includes(op.operation);
      const fresh = checkDisks && !folderChange && !data.activity ? await loadStorage() : null;
      if (seq !== revision) return false;
      burnIns = allBurns;
      if (fresh) {
        latest = fresh;
        replacing = "";
      }
      unavailable = false;
      if (!data.busy) answer = answered();
      if (!data.activity) {
        if (pending) {
          if (pending === id && gone && !data.busy) {
            terminal = t("ui-pools-interrupted-check");
            forget(id);
            return true;
          }
          if (pending !== id || !op || op.id !== id) return false;
          if (
            op.state === "running" &&
            ["smart-parity-expand", "smart-pool-disk-add"].includes(op.operation) &&
            data.pools.some((p) => p.inventory?.activeExpandJob)
          ) {
            sessionStorage.removeItem(formKey);
            forget(id);
            return true;
          }
          if (resolved(op, data)) {
            expired = op.error === "plan-expired";
            try {
              const saved = JSON.parse(sessionStorage.getItem(formKey) ?? "null");
              if (saved?.id === id) {
                if (expired) previous = saved.form;
                sessionStorage.removeItem(formKey);
              }
            } catch {
              /* The original ID still resolves independently. */
            }
            const unshared = (op.result as { unshared?: string[] } | null)?.unshared;
            const report = unshared
              ? t("smart-restore-done") + (unshared.length ? " " + t("smart-restore-closed", { names: unshared.join(", ") }) : "")
              : (op.result as { checkSummary?: string } | null)?.checkSummary;
            terminal = expired
              ? t("ui-pools-this-plan-expired-nothing-was-changed")
              : op.state === "completed"
                ? report ?? t(
                    data.pools.some((p) => p.pool === (op.result as { pool?: string } | null)?.pool && p.recovery.action === "repairing")
                      ? "smart-repair-started"
                      : op.operation === "smart-pool-import"
                        ? "smart-found-done"
                      : op.operation === "smart-pool-scrub"
                        ? "ui-pools-check-completed"
                        : "ui-pools-change-completed",
                  ) + notErased(op.result)
                : op.state === "uncertain"
                  ? t(`ui-pools-interrupted-${interruption(op, data)}`)
                  : describeOperationError(op.error, op.result);
            forget(id);
            live = terminal + " " + live;
            if (continuation?.id === id) {
              const { pool: poolId, preset, name } = continuation;
              continuation = undefined;
              const pool = items.find((p) => p.pool === poolId);
              const created = (op.result as { area?: string } | null)?.area;
              const area = pool?.inventory?.areas.find((a) => a.id === created && a.preset === preset);
              if (op.state === "completed" && area && pool && writable(pool))
                openSmart({ kind: "folder", pool, area: area.id, folderName: name });
            }
          }
        }
      }
      return !data.activity;
    } catch (e) {
      if (seq === revision) {
        unavailable = true;
        answer = answered(e);
      }
      return false;
    } finally {
      if (seq === revision) {
        clearInterval(waiting);
        timer = setTimeout(() => void refresh(true), followAgain && !unavailable ? 0 : pending || checks.length || starting || smart?.activity || classicRebuild ? 2000 : 8000);
      }
    }
  }
  $effect(() => {
    initialStorage;
    latest = undefined;
  });
  $effect(() => {
    if (deleted && !raw.pools.some((p) => p.name === deleted)) deleted = "";
  });
  onMount(() => {
    void refresh(true);
    const sync = (event: StorageEvent) => {
      if (event.key === pendingKey) {
        pending = localStorage.getItem(pendingKey) ?? "";
        void refresh(true);
      }
    };
    window.addEventListener("storage", sync);
    return () => {
      window.removeEventListener("storage", sync);
      revision++;
      clearInterval(waiting);
      clearTimeout(timer);
    };
  });

  const NAME = /^[a-z][a-z0-9_-]{0,31}$/;
  const empty = $derived(storage.disks.filter((d) => eligible(d)));
  const noPoolsHint = $derived(
    starting
      ? t("storage-updates-itself")
      : empty.length
      ? t("pools-none-hint", { count: empty.length })
      : pending || smart?.activity
        ? t("ui-pools-storage-change-in-progress")
        : unavailable
          ? problem
          : !smart || !burnIns
            ? t("ui-pools-checking-burn-in-status")
            : t("pools-none-no-disks"),
  );

  function notErased(result: unknown): string {
    const serials = (result as { notErased?: string[] } | null)?.notErased ?? [];
    return serials.length ? " " + t("smart-destroy-not-erased", { serials: serials.join(", ") }) : "";
  }
  function activityText(raw: string | null | undefined): string {
    if (!raw) return "";
    const trimmed = raw.trim();
    if (!trimmed) return "";
    const key = `step-${trimmed}`;
    const translated = t(key);
    if (translated !== key) return translated;
    return /^[a-z0-9]+(-[a-z0-9]+)+$/.test(trimmed) ? t("ui-smart-pool-working") : trimmed;
  }

  const totalPools = $derived(items.length + storage.pools.length);
  const poolsConfirmedEmpty = $derived(
    totalPools === 0 && smart !== null && !unavailable && !starting && !pending && !smart.activity,
  );
  const poolAttentionCount = $derived(
    items.filter((p) => smartNeedsAttention(p)).length +
      storage.pools.filter((p) => classicNeedsAttention(p, storage.disks)).length,
  );
  const filteredSmart = $derived(filterSmartPools(items, query, poolFilter));
  const filteredClassic = $derived(filterClassicPools(storage.pools, query, poolFilter, storage.disks));

  const diskAttentionCount = $derived(
    storage.disks.filter((d) => diskNeedsAttention(d, burnInOf(d.disk.id))).length,
  );
  const filteredDisks = $derived(filterDisks(storage.disks, query, diskFilter, t, burnIns ?? []));
  const ours = (d: StorageDisk) => ["system", "pool", "vm", "inUse"].includes(d.role.kind);
  const testing = (d: StorageDisk) => Boolean(burns?.includes(d.disk.id));
  const diskGroups = $derived({
    unused: filteredDisks.filter((d) => eligible(d) && !testing(d)),
    inUse: filteredDisks.filter((d) => ours(d) || (eligible(d) && testing(d))),
    foreign: filteredDisks.filter((d) => d.role.kind !== "empty" && !ours(d)),
  });
  const foreignMountable = $derived(
    storage.disks.filter((d) => d.role.kind !== "empty" && !ours(d) && !testing(d)),
  );

  const allPoolKeys = $derived([
    ...items.map((p) => `smart:${p.pool}`),
    ...storage.pools.map((p) => `classic:${p.name}`),
  ]);
  $effect(() => {
    if (!selectedKey || !allPoolKeys.includes(selectedKey)) {
      selectedKey = allPoolKeys[0] ?? "";
    } else if (!userSelected) {
      if (preview === "rebuild-popup") {
        const smartRb = items.find((p) => smartRebuildInfo(p, t));
        if (smartRb) {
          selectedKey = `smart:${smartRb.pool}`;
          return;
        }
        const classicRb = storage.pools.find((p) => classicRebuildInfo(p, t));
        if (classicRb) {
          selectedKey = `classic:${classicRb.name}`;
          return;
        }
      }
      if (allPoolKeys[0] && selectedKey !== allPoolKeys[0]) {
        selectedKey = allPoolKeys[0];
      }
    }
  });
  const selectedSmart = $derived<SmartPoolEntry | null>(
    selectedKey.startsWith("smart:") ? (items.find((p) => p.pool === selectedKey.slice(6)) ?? null) : null,
  );
  const selectedClassic = $derived<Pool | null>(
    selectedKey.startsWith("classic:") ? (storage.pools.find((p) => p.name === selectedKey.slice(8)) ?? null) : null,
  );

  let openedDisk = "";
  $effect(() => {
    if (openDisk && openDisk !== openedDisk && storage.disks.some((d) => d.disk.id === openDisk)) {
      openedDisk = openDisk;
      selectedDiskId = openDisk;
      mobileDiskDetail = true;
    } else if (!selectedDiskId || !storage.disks.some((d) => d.disk.id === selectedDiskId)) {
      selectedDiskId = filteredDisks[0]?.disk.id ?? storage.disks[0]?.disk.id ?? "";
    }
  });
  const selectedDisk = $derived(storage.disks.find((d) => d.disk.id === selectedDiskId) ?? null);

  $effect(() => {
    selectedKey;
    activeTab = "overview";
  });

  $effect(() => {
    const key = `smart:${openFolder?.pool}`;
    if (openFolder && allPoolKeys.includes(key)) untrack(() => selectPool(key));
  });
  let openedPool: typeof openPool;
  $effect(() => {
    if (!openPool || openPool === openedPool) return;
    const { name } = openPool;
    const smartPool = items.find((p) => nameOf(p) === name || p.pool === name);
    const key = smartPool ? `smart:${smartPool.pool}` : `classic:${name}`;
    if (!allPoolKeys.includes(key)) return;
    openedPool = openPool;
    untrack(() => selectPool(key));
  });
  function selectPool(key: string) {
    userSelected = true;
    tab = "pools";
    selectedKey = key;
  }
  function selectDisk(id: string) {
    tab = "disks";
    selectedDiskId = id;
    mobileDiskDetail = true;
  }
  function openDiskSmart(id: string) {
    const d = storage.disks.find((x) => x.disk.id === id);
    if (!d) return;
    smartDiskModal = d;
    smartDiskModalOpen = true;
  }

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
    if (layout === "single" && chosen.length > 1) chosen = [];
  });
  const disksOk = $derived(layout === "single" ? chosen.length === 1 : chosen.length >= minimum[layout]);
  function startPool(preselectDiskId?: string) {
    name = storage.pools.length ? "" : "tank";
    kind = "zfs";
    if (preselectDiskId && empty.length === 1) {
      layout = "single";
      chosen = [preselectDiskId];
    } else {
      layout = empty.length >= 2 ? "mirror" : "single";
      chosen = preselectDiskId ? [preselectDiskId] : [];
    }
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
  function triggerNewPool(preselectDiskId?: string) {
    if (preselectDiskId) {
      startPool(preselectDiskId);
      return;
    }
    if (free) {
      origin = document.activeElement as HTMLElement;
      choosing = true;
    } else {
      startPool();
    }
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
    const blob = new Blob([`${t("pool-recovery-file", { name: name || "pool" })}\n\n${recoveryKey}\n`], {
      type: "text/plain",
    });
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

  let parityPool = $state<Pool | null>(null);
  let parityOpen = $state(false);
  let parityDisk = $state("");
  let parityPassphrase = $state("");
  $effect(() => {
    if (!parityOpen) parityPassphrase = "";
  });
  const healthTone = (h: string) => (h === "online" ? "success" : h === "degraded" || h === "locked" ? "warning" : "error");

  let unlockPool = $state<Pool | null>(null);
  let unlockOpen = $state(false);
  // Opened with its recovery key just now, because its passphrase was on another system disk.
  let newKeys = $state("");
  let resealPool = $state<Pool | null>(null);
  let resealOpen = $state(false);
  const isLocked = isPoolLocked;
  function lockReasonText(p: Pool): string {
    if (p.kind === "btrfs" && p.lockReason === "manual-unlock-required" && p.disks.length === 1 && !member(p.disks[0])) {
      return memberTitle(p.disks[0]) + ". " + t("pool-lock-reason-missing-member", { name: p.name });
    }
    if (p.lockReason === "zfs-not-loaded") return t("error-zfs-not-loaded");
    if (p.kind === "array" && p.lockReason === "read-only") {
      const missing = p.disks.filter((id) => !member(id));
      if (missing.length === 0) return t("array-read-only-returned", { name: p.name });
      if (p.parity?.mode === "snapraid" && missing.length === 1) return t("array-read-only-parity");
      return t("array-read-only", { name: p.name, count: missing.length, disks: missing.map(shortId).join(", ") });
    }
    if (p.kind === "array") return t("pool-locked-hint", { name: p.name });
    const split = p.older?.split;
    if (split) {
      if (p.lockReason === "read-only") return t("pool-read-only-split", { name: p.name, disk: shortId(split.shown) });
      const disks = split.disks.map((d) => lastUsed(shortId(d.disk), d.lastUsed)).join(", ");
      return t(split.certain ? "pool-lock-reason-split" : "pool-lock-reason-split-unsure", { name: p.name, disks });
    }
    if (p.kind === "zfs" && p.lockReason === "read-only") return t("pool-read-only-older", { name: p.name });
    if (p.passphrase === "lost" && ["tpm-refused", "manual-unlock-required"].includes(p.lockReason ?? "")) return t("pool-unlock-lost");
    const [, reason, names] = /^([^:]*)(?::(.*))?$/.exec(p.lockReason ?? "default") ?? [];
    const key = `pool-lock-reason-${reason}${names === "" ? "-unknown" : ""}`;
    const shown = ["other-disks", "old-data", "older-copy"].includes(reason) ? (names ?? "").split(",").map((id) => shortId(id)).join(", ") : (names ?? "");
    const resolvedText = t(key, { name: p.name, names: shown });
    return resolvedText === key ? t("pool-lock-reason-default", { name: p.name }) : resolvedText;
  }

  const hasOlderCopy = (p: Pool) => !!p.lockReason?.startsWith("older-copy");
  const hasOtherDisks = (p: Pool) => !!p.lockReason?.startsWith("other-disks");
  let useDisksPool = $state<Pool | null>(null);
  let useDisksOpen = $state(false);

  let readOnlyPool = $state<Pool | null>(null);
  let readOnlyOpen = $state(false);
  let readOnlyKeyOpen = $state(false);
  let readOnlyEnd = $state(false);
  const allConnected = (p: Pool) => p.disks.every((id) => member(id));
  const canOpenReadOnly = (p: Pool) =>
    hasOlderCopy(p) || p.kind === "btrfs" && p.layout === "mirror" && (isPoolClosed(p) || isLocked(p)) && !allConnected(p) && p.disks.some((id) => member(id)) &&
    !/^(rebuilding|other-disks|wrong-disk-|disks-pulled-in-use)/.test(p.lockReason ?? "");
  function openReadOnly(pool: Pool) {
    readOnlyPool = pool;
    if (pool.encrypted) readOnlyKeyOpen = true;
    else readOnlyOpen = true;
  }
  const opensAgain = (p: Pool) => !p.older?.split && allConnected(p);
  const readOnlyEnding = $derived(readOnlyPool && !readOnlyPool.encrypted && opensAgain(readOnlyPool) ? "pool-open-normally" : "pool-close-read-only");

  const largestDisk = (pool: Pool) =>
    Math.max(0, ...storage.disks.filter((d) => pool.disks.includes(d.disk.id)).map((d) => d.disk.sizeBytes));
  const parityDisksFor = (pool: Pool) =>
    [...storage.disks.filter((d) => d.disk.id === pool.parity?.disk), ...empty].filter((d) => d.disk.sizeBytes >= largestDisk(pool));
  function startParity(pool: Pool) {
    parityPool = pool;
    parityDisk = parityDisksFor(pool)[0]?.disk.id ?? "";
    parityPassphrase = "";
    parityOpen = true;
  }
  const parityRequest = (prepId?: string) => ({
    operation: "array-parity",
    params: { pool: parityPool?.name, mode: "snapraid", disk: parityDisk, ...(prepId ? { prepId } : {}) },
  });

  // Replacing a missing or failing disk.
  let replacing = $state("");
  let replacePool = $state<Pool | null>(null);
  let replaceOld = $state("");
  let replaceNew = $state("");
  let replaceOpen = $state(false);
  // The new disk of an encrypted mirror gets the pool's own keys.
  let replaceKey = $state("");
  let replacePassphrase = $state("");
  const replaceEncrypted = $derived(!!replacePool?.encrypted && replacePool.kind === "btrfs");
  const replaceArrayEncrypted = $derived(!!replacePool?.parity?.encrypted);
  $effect(() => {
    if (!replaceOpen) replaceKey = replacePassphrase = "";
  });
  const replaceRequest = (prepId?: string) => ({
    operation: "disk-replace",
    params: { pool: replacePool?.name, old: replaceOld, new: replaceNew, ...(prepId ? { prepId } : {}) },
  });
  async function prepareReplace() {
    if (replacePool && replaceArrayEncrypted)
      return replaceRequest((await api.arrayKey(replacePool.name, replacePassphrase)).prepId);
    if (!replacePool || !replaceEncrypted) return replaceRequest();
    return replaceRequest((await api.replaceKey(replacePool.name, replaceOld, replaceKey, replacePassphrase)).prepId);
  }
  const replaceCandidates = $derived(eligibleReplacementDisks(replacePool, replaceOld, [
    ...storage.disks.filter((d) => d.role.kind === "unfinished" && d.role.pool === replacePool?.name && !!d.byId && !d.identityShared),
    ...empty,
  ]));
  function startReplace(pool: Pool, old: string) {
    replacePool = pool;
    replaceOld = old;
    replaceNew = "";
    replaceOpen = true;
  }
  const allDisks = $derived(storage.disks.map((d) => d.disk));
  const member = (id: string) => storage.disks.find((d) => d.disk.id === id);
  const shortId = (id: string) => id.replace(/^(serial|wwn)-/, "");
  function memberTitle(id: string) {
    const d = member(id);
    return d ? `${driveName(d.disk, t)} · ${d.disk.serial}` : t("pool-disk-missing-title", { serial: shortId(id) });
  }
  // A mirror that is left with a disk that was away or failed before.
  const mayBeOlder = (pool: Pool | null) => !!pool && (pool.kind === "btrfs" ? !!pool.older : isReturnedAlone(pool));
  const isReturnedAlone = (pool: Pool) => pool.kind === "zfs" && !allConnected(pool) && (pool.secondCopy === "updating" || pool.secondCopy === "failed");
  // ZFS stopped it when it lost its disks. Only a restart opens it again.
  const isSuspended = (pool: Pool) => pool.health === "suspended";
  const replacementPending = (pool: Pool) => replacing === pool.name || classicRebuildInfo(pool, t)?.kind === "rebuild";
  const canReplace = (pool: Pool, id: string) => !replacementPending(pool) && !isSuspended(pool) && pool.replaceable.includes(id) && !(mayBeOlder(pool) && member(id));
  // A connected mirror disk that only a clean full check can clear.
  function scrubNeeded(pool: Pool, id: string) {
    const scrub = pool.checks.find((c) => c.kind === "scrub");
    const health = member(id)?.disk.health;
    const open = pool.kind === "btrfs" && !pool.lockReason && !pool.secondCopy && pool.disks.every((d) => member(d));
    return open && pool.unprovenDisk === id && health !== "attention" && health !== "failing" && scrub?.lastResult !== "failed" ? scrub : undefined;
  }
  // The parity can bring back one disk, and only when all the others can be read.
  function arrayRisk(pool: Pool, id: string) {
    if (pool.parity?.disk === id) return "pool-disk-risk-array-parity";
    if (pool.parity?.mode !== "snapraid" || !pool.parity.lastSync) return "pool-disk-risk-array-none";
    const lost = (d?: StorageDisk) => !d || d.silent || d.disk.health === "failing";
    return pool.disks.some((other) => other !== id && lost(member(other))) ? "pool-disk-risk-array-several" : "pool-disk-risk-array";
  }
  function memberProblem(pool: Pool, id: string) {
    const d = member(id);
    if (mayBeOlder(pool)) {
      if (!d) return t("pool-newer-on-missing", { disks: shortId(id) });
      const trouble = d.disk.health === "attention" || d.disk.health === "failing";
      const notes = trouble ? `${[t(`health-${d.disk.health}`), ...d.disk.healthNotes].join(" · ")}. ` : "";
      return notes + t("pool-disk-older", { name: pool.name });
    }
    const risk = t(pool.kind === "array" ? arrayRisk(pool, id) : "pool-disk-risk", { name: pool.name });
    if (!d) return `${t("pool-disk-missing")} ${risk}`;
    if (scrubNeeded(pool, id)) return t("pool-disk-check-needed", { name: pool.name });
    if (pool.unprovenDisk === id) return t("pool-disk-unproven", { name: pool.name });
    return `${[t(`health-${d.disk.health}`), ...d.disk.healthNotes].join(" · ")}. ${risk}`;
  }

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
    await tick();
    changeOpen = true;
  }
  function choose(pool: Pool) {
    changePool = pool;
    chooserOpen = true;
  }
  function startAddDisk(pool: Pool) {
    const opts = changes(pool);
    if (opts.some((c) => c.mode === "space")) {
      void startChange(pool, "space");
    } else if (opts.length) {
      choose(pool);
    }
  }
  const vdevDisks = (paths: string[]) =>
    paths
      .map((p) => storage.disks.find((d) => d.byId === p))
      .map((d, i) => (d ? `${driveName(d.disk, t)} (${bytes(d.disk.sizeBytes)})` : paths[i].split("/").pop()))
      .join(", ");
  const vdevTitle = (kind: string, count: number) => t(`vdev-${kind}`, { count });
  const dataDisks = (pool: Pool) =>
    pool.vdevs.length ? pool.vdevs.filter((v) => v.role === "data").reduce((n, v) => n + v.disks.length, 0) : pool.disks.length;

  function diskRoleInClassicPool(pool: Pool, disk: StorageDisk): string {
    for (const v of pool.vdevs) {
      if (v.disks.includes(disk.byId)) {
        if (v.role === "cache") return t("pool-role-cache");
        if (v.role === "special") return t("pool-role-special");
        return t(`layout-${pool.layout}`);
      }
    }
    if (pool.parity?.disk === disk.disk.id) return t("pool-parity");
    return transportName(disk.disk.transport) || (disk.disk.rotational ? "HDD" : "SSD");
  }

  const SIDE_CHANGES: ChangeMode[] = ["delete", "release", "files-open", "files-undo"];
  function changes(pool: Pool): { mode: ChangeMode; icon: string; advanced?: boolean }[] {
    if (pool.adopted)
      return [
        { mode: "files-open", icon: "users" },
        ...(pool.filesOpened ? [{ mode: "files-undo" as const, icon: "history" }] : []),
        { mode: "release", icon: "log-out" },
      ];
    if (isSuspended(pool)) return [];
    const release = { mode: "release" as const, icon: "log-out" };
    const files = pool.foreign ? [{ mode: "files-open" as const, icon: "users" }, ...(pool.filesOpened ? [{ mode: "files-undo" as const, icon: "history" }] : [])] : [];
    const locked = isLocked(pool) && pool.kind === "btrfs";
    if (pool.lockReason && !isPoolClosed(pool) && !locked) return isLocked(pool) ? [release] : [];
    if (isPoolClosed(pool) || locked) return [release, { mode: "delete", icon: "trash-2", advanced: true }];
    const zfs = pool.kind === "zfs";
    const data = pool.vdevs.filter((v) => v.role === "data");
    const oneVdev = data.length === 1;
    const attachable = zfs && oneVdev && (data[0].kind.startsWith("raidz") || data[0].kind === "disk" || data[0].kind === "mirror");
    return [
      ...(zfs ? [{ mode: "cache" as const, icon: "zap" }] : []),
      ...(zfs || !pool.encrypted ? [{ mode: "space" as const, icon: "plus" }] : []),
      ...(attachable ? [{ mode: "attach" as const, icon: "hard-drive-upload" }] : []),
      ...(zfs && pool.layout !== "single" ? [{ mode: "upgrade" as const, icon: "arrow-right-left" }] : []),
      ...(zfs ? [{ mode: "special" as const, icon: "layers", advanced: true }] : []),
      ...files,
      release,
      { mode: "delete" as const, icon: "trash-2", advanced: true },
    ];
  }
  $effect(() => {
    if (preview === "rebuild-popup") {
      untrack(() => {
        rebuildOpen = true;
      });
      return;
    }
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
  let gonePool = $state<Pool | null>(null);
  let goneOpen = $state(false);
  async function saveNotRestored(pool: Pool) {
    try {
      const { files } = await api.notRestored(pool.name);
      const a = document.createElement("a");
      a.href = URL.createObjectURL(new Blob([files], { type: "text/plain" }));
      a.download = `${pool.name}-files.txt`;
      a.click();
      URL.revokeObjectURL(a.href);
    } catch (e) {
      showToast("error", t("array-not-restored-list"), describe(e));
    }
  }
  async function quietly(operation: string, params: Record<string, unknown>, done: string) {
    try {
      const op = await api.plan(operation, params);
      const result = await runPlanned(op);
      if (result.state === "completed") showToast("success", done);
      else showToast("error", describeOperationError(result.error, result.result));
    } catch (e) {
      showToast("error", describe(e));
    }
    onchanged();
  }

  const classicRebuild = $derived(selectedClassic ? classicRebuildInfo(selectedClassic, t) : null);
  const fullPool = $derived(
    selectedClassic && selectedClassic.kind !== "array" && selectedClassic.health === "online" &&
    selectedClassic.sizeBytes > 0 && Math.round(100 * selectedClassic.usedBytes / selectedClassic.sizeBytes) >= 100
      ? selectedClassic.name : null,
  );
  let snapshots = $state<SnapshotWithSize[]>([]);
  let snapshotRefresh = $state(0);
  $effect(() => {
    snapshots = [];
    if (!fullPool) return;
    void snapshotRefresh;
    let active = true;
    void api.allSnapshots().then((rows) => {
      if (active) snapshots = rows.sort((a, b) => a.createdAt - b.createdAt);
    }).catch(() => {});
    return () => { active = false; };
  });
  const oldest = $derived(snapshots.find((s) =>
    s.createdAt > 0 && (s.automatic || /^[a-z][a-z0-9_-]{0,31}$/.test(s.name)) && !s.name.startsWith("replica-") && s.dataset !== storage.backups &&
    shareableDataset(s.dataset) && !s.dataset.includes("/replica-") && s.dataset.split("/").length === 2 &&
    selectedClassic?.datasets.some((d) => d.name === s.dataset),
  ));
  const classicSegments = $derived(selectedClassic ? classicCapacitySegments(selectedClassic, t("overview-pool-other")) : []);
  const classicMemberDisks = $derived.by(() => {
    if (!selectedClassic) return [];
    const ids = [...new Set([...selectedClassic.disks, ...selectedClassic.replaceable])];
    return ids.map((id) => ({
      id,
      disk: member(id) ?? null,
      replaceable: selectedClassic.replaceable.includes(id),
    }));
  });
  const memberDisks = $derived<DiskEntry[]>(
    classicMemberDisks.map(({ id, disk: d, replaceable }) => {
      const standing = standingOf(d?.disk, d?.silent);
      const doubted = !!selectedClassic && (replaceable || selectedClassic.unprovenDisk === id) && (standing === "good" || standing === "unknown");
      return {
        key: id,
        diskId: d?.disk.id,
        standing: doubted ? "attention" : standing,
        name: d ? driveName(d.disk, t) : memberTitle(id),
        tag: d ? formatDiskSlot(d.disk, t) || (standing === "good" && !doubted ? driveTag(d.disk, allDisks, t) : d.disk.serial) : "",
        sizeBytes: d?.disk.sizeBytes,
        look: d?.disk ?? { rotational: true, transport: "" },
        notes: doubted && selectedClassic ? [memberProblem(selectedClassic, id)] : d?.disk.healthNotes,
        temperatureCelsius: d?.disk.temperatureCelsius,
        powerOnHours: d?.disk.powerOnHours,
        asleep: d?.disk.asleep,
        role: d && selectedClassic ? diskRoleInClassicPool(selectedClassic, d) : undefined,
      };
    }),
  );
  const classicScrubCheck = $derived(selectedClassic?.checks.find((c) => c.kind === "scrub") ?? null);
  const addTarget = $derived.by(() => {
    if (selectedSmart) {
      return enabled && (writable(selectedSmart) || takesDisk(selectedSmart)) && selectedSmart.inventory && selectedSmart.inventory.members.length < 32
        ? { name: nameOf(selectedSmart), smart: selectedSmart }
        : null;
    }
    const eligible = (p: Pool) => !isLocked(p) && changes(p).some((c) => c.mode === "space");
    const classic = selectedClassic ?? storage.pools.find(eligible);
    return classic && eligible(classic) ? { name: classic.name, classic } : null;
  });
  function addFreeDiskToTarget() {
    if (addTarget?.smart) openSmart({ kind: "add", pool: addTarget.smart });
    else if (addTarget?.classic) startAddDisk(addTarget.classic);
  }
  onAssistantChange(() => void refresh(true));
</script>

{#snippet poolBadge(pool: Pool)}
  {#if answer !== "fresh"}<Badge tone="neutral">{problem}</Badge>
  {:else if pool.health === "online" && silentMember(pool, storage.disks)}<Badge tone="warning">{t("pool-disk-silent")}</Badge>
  {:else}<Badge tone={healthTone(displayedPoolHealth(pool))}>{t(`health-pool-${displayedPoolHealth(pool)}`)}</Badge>{/if}
{/snippet}

<div class="sr" role="status" aria-live="polite" aria-atomic="true">{live}</div>

<SplitView label={t("nav-group-storage")} open={!(tab === "disks" && !mobileDiskDetail)} width="336px">
  {#snippet switcher()}
  <div class="mobile-bar">
    <div class="mobile-pills">
      {#each items as item (item.pool)}
        {@const key = `smart:${item.pool}`}
        {@const rb = smartRebuildInfo(item, t)}
        <button
          type="button"
          class="m-pill"
          class:active={tab === "pools" && selectedKey === key}
          onclick={() => selectPool(key)}
        >
          <Icon name="layers" size={13} />
          <span>{nameOf(item)}{rb?.percent != null ? ` · ${rb.percent}%` : ""}</span>
        </button>
      {/each}
      {#each storage.pools as pool (pool.name)}
        {@const key = `classic:${pool.name}`}
        {@const rb = classicRebuildInfo(pool, t)}
        <button
          type="button"
          class="m-pill"
          class:active={tab === "pools" && selectedKey === key}
          onclick={() => selectPool(key)}
        >
          <Icon name="database" size={13} />
          <span>{pool.name}{rb?.percent != null ? ` · ${rb.percent}%` : ""}</span>
        </button>
      {/each}
      <button
        type="button"
        class="m-pill"
        class:active={tab === "disks" && diskFilter !== "free"}
        onclick={() => {
          tab = "disks";
          diskFilter = "all";
          mobileDiskDetail = false;
        }}
      >
        <span>{t("disks-tab", { count: storage.disks.length })}</span>
      </button>
      {#if empty.length > 0}
        <button
          type="button"
          class="m-pill warn"
          class:active={tab === "disks" && diskFilter === "free"}
          onclick={() => {
            tab = "disks";
            diskFilter = "free";
            mobileDiskDetail = false;
          }}
        >
          <span>{t("pools-free-count", { count: empty.length })}</span>
        </button>
      {/if}
    </div>
    <Button
      variant="primary"
      size="md"
      icon="plus"
      disabled={!smart || !!smart.activity || (!!pending && !waitingHere) || (!smart.supported && !empty.length)}
      onclick={() => triggerNewPool()}
    />
  </div>

  {/snippet}

  {#snippet list()}
    <div class="list-head">
      <div class="list-title-row">
        <h1>{t("nav-group-storage")}</h1>
        <Button
          variant="primary"
          size="md"
          icon="plus"
          disabled={!smart || !!smart.activity || (!!pending && !waitingHere) || (!smart.supported && !empty.length)}
          onclick={() => triggerNewPool()}
        >
          {t("pools-new")}
        </Button>
      </div>

      <Segmented
        label={t("pools-view")}
        bind:value={tab}
        options={[
          { value: "pools", label: t("pools-tab", { count: totalPools }) },
          { value: "disks", label: t("disks-tab", { count: storage.disks.length }) },
        ]}
      />

      <SearchField
        placeholder={t(tab === "pools" ? "pools-filter" : "disks-filter")}
        bind:value={query}
      />

      {#if tab === "pools" && (poolAttentionCount > 0 || empty.length > 0)}
        <div class="filters">
          <button type="button" class="pill" class:active={poolFilter === "all"} onclick={() => (poolFilter = "all")}>
            {t("pools-filter-all", { count: totalPools })}
          </button>
          {#if poolAttentionCount > 0}
            <button
              type="button"
              class="pill"
              class:active={poolFilter === "attention"}
              class:warn={poolFilter !== "attention"}
              onclick={() => (poolFilter = "attention")}
            >
              {t("pools-filter-attention", { count: poolAttentionCount })}
            </button>
          {/if}
          {#if empty.length > 0}
            <button
              type="button"
              class="pill"
              onclick={() => {
                tab = "disks";
                diskFilter = "free";
              }}
            >
              {t("pools-filter-free", { count: empty.length })}
            </button>
          {/if}
        </div>
      {:else if tab === "disks" && (diskAttentionCount > 0 || empty.length > 0)}
        <div class="filters">
          <button type="button" class="pill" class:active={diskFilter === "all"} onclick={() => (diskFilter = "all")}>
            {t("pools-filter-all", { count: storage.disks.length })}
          </button>
          {#if diskAttentionCount > 0}
            <button
              type="button"
              class="pill"
              class:active={diskFilter === "attention"}
              class:warn={diskFilter !== "attention"}
              onclick={() => (diskFilter = "attention")}
            >
              {t("pools-filter-attention", { count: diskAttentionCount })}
            </button>
          {/if}
          {#if empty.length > 0}
            <button
              type="button"
              class="pill"
              class:active={diskFilter === "free"}
              onclick={() => (diskFilter = "free")}
            >
              {t("pools-filter-free", { count: empty.length })}
            </button>
          {/if}
        </div>
      {/if}
    </div>

    <div class="items">
      {#if tab === "pools"}
        {#if filteredSmart.length === 0 && filteredClassic.length === 0}
          <div class="no-matches">
            {totalPools > 0
              ? t("pools-no-match")
              : poolsConfirmedEmpty
                ? t("pools-none")
                : pending || smart?.activity
                  ? (activityText(smart?.activity?.progress) || t("ui-pools-storage-change-in-progress"))
                  : unavailable
                    ? problem
                    : t("loading")}
          </div>
        {/if}

        {#each filteredSmart as item (item.pool)}
          {@const key = `smart:${item.pool}`}
          {@const rb = smartRebuildInfo(item, t)}
          {@const isBlocked = !writable(item)}
          {@const verifiedMembers = item.inventory?.members?.length
            ? item.inventory.members
            : (item.decision?.expected ?? []).filter((r) => item.decision?.verified.includes(r.expected.records_guid)).map((r) => r.expected)}
          {@const rawBytes = item.space?.sizeBytes ?? 0}
          {@const usedBytes = item.space?.usedBytes ?? null}
          {@const fullest = item.space?.fullest}
          {@const mixed = (item.space?.protections?.length ?? 0) > 1}
          {@const pct = fullest ? Math.min(100, Math.round((fullest.usedBytes / fullest.sizeBytes) * 100)) : null}
          {@const folderCount = item.inventory?.folders.filter((f) => !f.retainedUntil).length ?? recoveryFolders(item)?.length}
          <button
            type="button"
            class="pool-card"
            class:selected={selectedKey === key}
            onclick={() => selectPool(key)}
          >
            <div class="pool-card-top">
              <span class="pool-card-name">
                <Icon name="layers" size={14} />
                <strong>{nameOf(item, t("smart-unnamed-pool"))}</strong>
              </span>
              {#if item.fileCheck}
                <Badge tone="neutral">{t("pool-state-scrubbing")}</Badge>
              {:else if item.rebuild?.unattended && item.rebuild.stage === "check"}
                <Badge tone="neutral">{t("smart-parity-checking")}</Badge>
              {:else if rb}
                <Badge tone={rb.tone}>
                  {t(rb.kind === "rebuild" ? "pool-state-rebuilding" : "pool-state-working")}{rb.percent != null ? ` ${rb.percent}%` : ""}
                </Badge>
              {:else if opening(item)}
                <Badge tone="neutral">{t("backups-preparing")}</Badge>
              {:else if isBlocked}
                <Badge tone="warning">{t("overview-smart-pool-attention")}</Badge>
              {:else if late || smartNeedsAttention(item)}
                <Badge tone="warning">{t("health-attention")}</Badge>
              {:else if answer !== "fresh"}
                <Badge tone="neutral">{problem}</Badge>
              {:else if networkFoldersOpening(item, shareAccounts)}
                <Badge tone="neutral">{t("smart-network-folders-opening")}</Badge>
              {:else if reopeningFolders(item)}
                <Badge tone="neutral">{t("smart-reopening")}</Badge>
              {:else}
                <Badge tone="success">{t("health-pool-online")}</Badge>
              {/if}
            </div>
            <div class="pool-card-sub">
              Smart Pool{item.disconnectedDisks?.length
                ? " · " + t("smart-no-disks-connected", { count: item.disconnectedDisks.length })
                : item.recovery.movePaused ? " · " + t("smart-move-paused")
                : opening(item) && !item.inventory ? "" : " · " + t("plan-disks", { count: verifiedMembers.length })}
            </div>
            {#if pct != null}
              <div class="mini-bar" aria-hidden="true">
                <div class="mini-bar-fill" style:width="{pct}%"></div>
              </div>
            {/if}
            <div class="pool-card-foot">
              {#if !item.recovery.movePaused && !item.disconnectedDisks?.length && (fullest || usedBytes != null || rawBytes)}<span>{fullest ? `${mixed ? `${t(`protection-type-${fullest.protection}`)} ` : ""}${bytes(fullest.usedBytes)} / ${bytes(fullest.sizeBytes)}` : usedBytes != null ? t("protection-used", { size: bytes(usedBytes) }) : t("pool-raw", { size: bytes(rawBytes) })}</span>{/if}
              {#if folderCount != null}<span>{t("pool-folder-count", { count: folderCount })}</span>{/if}
            </div>
          </button>
        {/each}

        {#each filteredClassic as pool (pool.name)}
          {@const key = `classic:${pool.name}`}
          {@const rb = classicRebuildInfo(pool, t)}
          {@const locked = isLocked(pool)}
          {@const pct = pool.sizeBytes > 0 ? Math.min(100, Math.round((pool.usedBytes / pool.sizeBytes) * 100)) : 0}
          <button
            type="button"
            class="pool-card"
            class:selected={selectedKey === key}
            onclick={() => selectPool(key)}
          >
            <div class="pool-card-top">
              <span class="pool-card-name">
                <Icon name="database" size={14} />
                <strong>{pool.name}</strong>
              </span>
              {#if locked}
                <Badge tone="warning">{t("health-pool-locked")}</Badge>
              {:else if rb}
                <Badge tone={rb.tone}>
                  {t(rb.kind === "rebuild" ? "pool-state-rebuilding" : rb.kind === "scrub" ? "pool-state-scrubbing" : "pool-state-working")}{rb.percent != null ? ` ${rb.percent}%` : ""}
                </Badge>
              {:else if pool.parity?.mode === "none" && pool.health === "online"}
                <Badge tone="warning">{t("array-unprotected")}</Badge>
              {:else}
                {@render poolBadge(pool)}
              {/if}
            </div>
            <div class="pool-card-sub">
              <span>{t(`kind-${pool.kind}`)} {t(`layout-${pool.layout}`)} · {t("plan-disks", { count: dataDisks(pool) })}</span>
              {#if pool.encrypted}
                <span class="enc-tag"><Icon name="lock" size={11} /></span>
              {/if}
            </div>
            {#if isPoolClosed(pool)}
              <div class="pool-card-foot">
                <span>{t("pool-size-closed")}</span>
              </div>
            {:else if !locked}
              <div class="mini-bar" aria-hidden="true">
                <div class="mini-bar-fill" style:width="{pct}%"></div>
              </div>
              <div class="pool-card-foot">
                <span>{bytes(pool.usedBytes)} / {bytes(pool.sizeBytes)}</span>
                <span>{t("pool-folder-count", { count: pool.datasets.length })}</span>
              </div>
            {:else}
              <div class="pool-card-foot">
                <span>{t("pool-size-locked")}</span>
              </div>
            {/if}
          </button>
        {/each}

        {#if empty.length > 0 && poolFilter === "all" && !query.trim()}
          {@const firstFree = empty[0]}
          {@const freeTotal = empty.reduce((sum, d) => sum + d.disk.sizeBytes, 0)}
          <div class="rail-section-label">{t("pools-unassigned", { count: empty.length })}</div>
          <div class="free-card">
            <div class="free-card-top">
              <strong>{empty.length === 1 ? driveName(firstFree.disk, t) : t("pools-free-disks-ready", { count: empty.length })}</strong>
              <Badge tone="accent">{t("pools-free-size", { size: bytes(freeTotal) })}</Badge>
            </div>
            <div class="free-card-sub">
              {#if empty.length === 1}
                {[formatDiskSlot(firstFree.disk, t), transportName(firstFree.disk.transport), firstFree.disk.temperatureCelsius != null ? `${firstFree.disk.temperatureCelsius} °C` : ""].filter(Boolean).join(" · ")}
              {:else}
                {empty.map((d) => [driveName(d.disk, t), driveTag(d.disk, allDisks, t)].filter(Boolean).join(" ")).join(", ")}
              {/if}
            </div>
            <div class="free-card-actions">
              {#if addTarget}
                <Button size="md" onclick={addFreeDiskToTarget}>{t("pools-add-to", { name: addTarget.name })}</Button>
              {/if}
              <Button size="md" onclick={() => triggerNewPool(empty.length === 1 ? firstFree.disk.id : undefined)}>{t("pools-create")}</Button>
            </div>
          </div>
        {/if}
      {:else}
        {#if filteredDisks.length === 0}
          <div class="no-matches">{t("disks-no-match")}</div>
        {/if}

        {#if diskGroups.unused.length}
          <div class="rail-section-label">{t("disks-unassigned", { count: diskGroups.unused.length })}</div>
          {#each diskGroups.unused as d (d.disk.id)}
            {@const burn = burnInOf(d.disk.id)}
            <button type="button" class="disk-row-item" class:selected={selectedDiskId === d.disk.id} onclick={() => selectDisk(d.disk.id)}>
              <div class="disk-row-top">
                <span class="disk-row-name"><DriveIcon disk={d.disk} size={24} named /><span>{driveName(d.disk, t)}</span></span>
                <Badge tone="accent">{t("disk-free")}</Badge>
              </div>
              <div class="disk-row-sub">
                <span>{[bytes(d.disk.sizeBytes), driveTag(d.disk, allDisks, t)].filter(Boolean).join(" · ")}{d.disk.temperatureCelsius != null ? ` · ${d.disk.temperatureCelsius} °C` : ""}</span>
                {#if burn?.result === "passed"}<span class="ok-dot" title={t("burn-in-result-passed")}></span>{/if}
              </div>
            </button>
          {/each}
        {/if}

        {#if diskGroups.inUse.length}
          <div class="rail-section-label">{t("disks-in-use", { count: diskGroups.inUse.length })}</div>
          {#each diskGroups.inUse as d (d.disk.id)}
            {@const role = roleLabel(d.role)}
            {@const burn = burnInOf(d.disk.id)}
            <button type="button" class="disk-row-item" class:selected={selectedDiskId === d.disk.id} onclick={() => selectDisk(d.disk.id)}>
              <div class="disk-row-top">
                <span class="disk-row-name"><DriveIcon disk={d.disk} size={24} named /><span>{driveName(d.disk, t)}</span></span>
                {#if burn && !burn.finished}
                  <Badge tone="accent">{burn.percent}%</Badge>
                {:else}
                  <Badge tone={diskState(d).tone}>{diskState(d).label}</Badge>
                {/if}
              </div>
              <div class="disk-row-sub">
                <span>{[bytes(d.disk.sizeBytes), driveTag(d.disk, allDisks, t), role.label].filter(Boolean).join(" · ")}</span>
                {#if d.disk.temperatureCelsius != null}<span>{d.disk.temperatureCelsius} °C</span>{/if}
              </div>
            </button>
          {/each}
        {/if}

        {#if diskGroups.foreign.length}
          <div class="rail-section-label">{t("disks-other", { count: diskGroups.foreign.length })}</div>
          {#each diskGroups.foreign as d (d.disk.id)}
            {@const role = roleLabel(d.role)}
            <button type="button" class="disk-row-item" class:selected={selectedDiskId === d.disk.id} onclick={() => selectDisk(d.disk.id)}>
              <div class="disk-row-top">
                <span class="disk-row-name"><DriveIcon disk={d.disk} size={24} named /><span>{driveName(d.disk, t)}</span></span>
                <Badge tone={diskState(d).tone}>{diskState(d).label}</Badge>
              </div>
              <div class="disk-row-sub">
                <span>{[bytes(d.disk.sizeBytes), driveTag(d.disk, allDisks, t), role.label].filter(Boolean).join(" · ")}</span>
                {#if d.disk.temperatureCelsius != null}<span>{d.disk.temperatureCelsius} °C</span>{/if}
              </div>
            </button>
          {/each}
        {/if}
      {/if}
    </div>
  {/snippet}

  <main class="inspector">
    {#if (unavailable || busy || late) && (smart || storage.pools.length)}
      {@const calm = busy || starting}
      <div class="callout" class:warning={!calm} class:info={calm} role="status">
        <Icon name={calm ? "clock" : "triangle-alert"} size={16} />
        <div class="callout-body">
          <strong>{problem}</strong>
          <span>{problemHint}</span>
        </div>
        {#if !calm}<Button size="md" onclick={() => refresh(true)}>{t("ui-pools-retry")}</Button>{/if}
      </div>
    {/if}
    {#each checks as item (item.pool)}
      <div class="callout info" role="status">
        <Icon name="clock" size={16} />
        <div class="callout-body">
          <strong>{nameOf(item, t("smart-unnamed-pool"))} · {t("pool-state-scrubbing")}</strong>
          <span>{item.fileCheck?.total ? t("repair-count", item.fileCheck) : t("check-running")}</span>
        </div>
      </div>
    {/each}
    {#if (pending && !followingCheck) || smart?.activity}
      <div class="callout info" role="status">
        <Icon name="clock" size={16} />
        <div class="callout-body">
          <strong>{smart?.activity || waitingHere ? t("ui-pools-change-in-progress") : t("ui-pools-checking-whether-the-change-started")}</strong>
          <span>{activityText(smart?.activity?.progress ?? (waitingHere ? waitingStep : "")) || t("ui-pools-waiting-for-a-verified-result-do")}</span>
        </div>
      </div>
    {:else if terminal}
      <div class="callout info" role="status">
        <Icon name="info" size={16} />
        <div class="callout-body"><strong>{terminal}</strong></div>
        {#if expired}<Button size="md" disabled={!enabled} onclick={again}>{t("ui-pools-review-again")}</Button>{/if}
      </div>
    {/if}

    {#if tab === "disks"}
      <button type="button" class="mobile-back" onclick={() => (mobileDiskDetail = false)}>
        <Icon name="chevron-left" size={16} />
        <span>{t("overview-disks-all")}</span>
      </button>

      {#if selectedDisk}
        <DiskInspector
          disk={selectedDisk}
          burnIn={burnInOf(selectedDisk.disk.id)}
          onchanged={() => {
            void refresh(true);
            onchanged();
          }}
          onCreatePool={(diskId) => triggerNewPool(diskId)}
          onAddToPool={addTarget ? addFreeDiskToTarget : undefined}
          addTargetName={addTarget?.name ?? ""}
        />
      {:else}
        <div class="empty-state">
          <Icon name="hard-drive" size={28} />
          <h2>{t("disks-empty")}</h2>
          <p class="muted">{t("disks-pick-hint")}</p>
        </div>
      {/if}

      <Mounts disks={foreignMountable} {onchanged} />
    {:else if selectedSmart}
      {#key selectedSmart.pool}
        <SmartPool
          pool={selectedSmart}
          {openInstalled}
          {openVms}
          {recipient}
          pools={smart?.pools ?? []}
          openingShares={networkFoldersOpening(selectedSmart, shareAccounts)}
          storageDisks={storage.disks}
          hostBudget={smart?.hostBudget ?? null}
          {enabled}
          offReason={answer === "fresh" ? "" : `${problem}. ${problemHint}`}
          unsure={late ? t("health-attention") : answer === "fresh" ? "" : problem}
          change={openSmart}
          {refresh}
          onunlocked={() => {
            if (smart) smart = startsNow(smart, selectedSmart.pool);
            void refresh(true);
          }}
          onInspectDisk={openDiskSmart}
          openFolder={openFolder?.pool === selectedSmart.pool ? openFolder : undefined}
          onfolderopened={() => (openFolder = undefined)}
          previewRebuildPopup={preview === "rebuild-popup"}
        />
      {/key}
    {:else if selectedClassic}
      {@const pool = selectedClassic}
      {@const locked = isLocked(pool)}
      {@const closed = isPoolClosed(pool)}
      {@const pct = pool.sizeBytes > 0 ? Math.min(100, Math.round((pool.usedBytes / pool.sizeBytes) * 100)) : 0}
      {@const poolChanges = changes(pool)}

      <div class="insp-head">
        <div class="insp-title-row">
          <h2>{pool.name}</h2>
          {#if locked}
            <Badge tone="warning">{t("health-pool-locked")}</Badge>
          {:else if classicRebuild}
            <button
              type="button"
              class="status-pill-btn {classicRebuild.tone}"
              onclick={() => (rebuildOpen = true)}
              title={t("pool-view-progress")}
            >
              <span class="pill-dot"></span>
              <span>
                {displayedPoolHealth(pool) === "degraded" ? `${t("health-pool-degraded")} · ` : ""}{t(classicRebuild.kind === "rebuild" ? "pool-state-rebuilding" : classicRebuild.kind === "scrub" ? "pool-state-scrubbing" : "pool-state-working")}{classicRebuild.percent != null ? ` ${classicRebuild.percent}%` : "…"}
              </span>
              <Icon name="chevron-right" size={12} />
            </button>
          {:else if pool.parity?.mode === "none" && pool.health === "online"}
            <Badge tone="warning">{t("array-unprotected")}</Badge>
          {:else}
            {@render poolBadge(pool)}
          {/if}
          {#if pool.encrypted}
            <Badge tone="accent">{pool.tpmAutoUnlock ? t("pool-encrypted-tpm") : t("pool-encrypted-badge")}</Badge>
          {/if}
        </div>

        <div class="insp-actions">
          {#if locked}
            {#if pool.encrypted && pool.kind !== "array"}
              <Button variant="ghost" size="md" onclick={() => { resealPool = pool; resealOpen = true; }}>{t("pool-reseal-tpm")}</Button>
            {/if}
            <Button variant="primary" size="md" icon="lock-open" onclick={() => { unlockPool = pool; unlockOpen = true; }}>{t("pool-unlock")}</Button>
            {#if poolChanges.length}
              <Button variant="ghost" size="md" icon="sliders-horizontal" onclick={() => choose(pool)}>{t("apps-manage")}</Button>
            {/if}
          {:else}
            {#if classicScrubCheck && pool.health === "online"}
              <Button
                size="md"
                icon="refresh-cw"
                disabled={classicScrubCheck.running}
                onclick={() => quietly("pool-check-run", { pool: pool.name, kind: classicScrubCheck.kind }, t("check-started"))}
              >
                {t("check-scrub")}
              </Button>
            {/if}
            {#if poolChanges.length}
              {#if poolChanges.some((c) => !SIDE_CHANGES.includes(c.mode))}
                <Button variant="primary" size="md" icon="plus" onclick={() => startAddDisk(pool)}>{t("pool-add-disk")}</Button>
              {/if}
              <Button variant="ghost" size="md" icon="sliders-horizontal" onclick={() => choose(pool)}>{t("apps-manage")}</Button>
            {/if}
          {/if}
        </div>
      </div>

      <div class="tabs" role="tablist" aria-label={pool.name}>
        <button type="button" role="tab" aria-selected={activeTab === "overview"} class:active={activeTab === "overview"} onclick={() => (activeTab = "overview")}>
          {t("nav-overview")}
        </button>
        <button type="button" role="tab" aria-selected={activeTab === "disks"} class:active={activeTab === "disks"} onclick={() => (activeTab = "disks")}>
          {t("pool-tab-disks")} <span class="tab-count">{classicMemberDisks.length}</span>
        </button>
        <button type="button" role="tab" aria-selected={activeTab === "folders"} class:active={activeTab === "folders"} onclick={() => (activeTab = "folders")}>
          {t("pool-datasets")} {#if !closed}<span class="tab-count">{pool.datasets.length}</span>{/if}
        </button>
        <button type="button" role="tab" aria-selected={activeTab === "details"} class:active={activeTab === "details"} onclick={() => (activeTab = "details")}>
          {t("pool-tab-details")}
        </button>
      </div>

      {#if activeTab === "overview"}
        {#if locked}
          {#snippet unlock()}<Button variant="primary" size="md" onclick={() => { unlockPool = pool; unlockOpen = true; }}>{t("pool-unlock")}</Button>{/snippet}
          {#snippet readOnlyInstead()}<Button size="md" onclick={() => openReadOnly(pool)}>{t("pool-open-read-only")}</Button>{/snippet}
          <ProblemBox icon="lock" action={unlock} others={canOpenReadOnly(pool) ? readOnlyInstead : undefined}>
            <strong>{t("pool-locked")}</strong>
            <span>{lockReasonText(pool)}</span>
          </ProblemBox>
        {/if}

        {#if newKeys === pool.name && !locked}
          <div class="card"><div class="rows-flush"><PoolKeys {pool} tpmReady={storage.tpmReady} {onchanged} /></div></div>
        {/if}

        {#if !locked && pool.lockReason}
          {@const readOnly = pool.lockReason === "read-only"}
          <div class="callout {readOnly || pool.lockReason === "rebuilding" ? "warning" : "danger"}">
            <Icon name="triangle-alert" size={16} />
            <div class="callout-body"><span>{readOnly && pool.kind !== "array" && opensAgain(pool) ? t(pool.encrypted ? "pool-read-only-returned-encrypted" : "pool-read-only-returned", { name: pool.name }) : lockReasonText(pool)}{readOnly && pool.older && pool.kind === "btrfs" ? ` ${olderState(pool.older.lastChange)}` : ""}</span>{#if pool.older?.split}{#if !readOnly}<span>{t("pool-split-see", { disk: shortId(pool.older.split.shown) })}{pool.older.split.disconnect.length ? ` ${t("pool-split-next", { others: pool.older.split.disconnect.map(shortId).join(", "), count: pool.older.split.disconnect.length })}` : ""}</span>{/if}{:else if hasOlderCopy(pool)}<span>{t("pool-older-copy-lost")}</span>{/if}{#if pool.kind === "zfs" && !pool.older?.split && pool.older?.lastChange}<span>{olderCopy(pool.older.lastChange)}</span>{/if}</div>
            {#if readOnly && pool.kind !== "array"}
              <Button size="md" onclick={() => { readOnlyPool = pool; readOnlyEnd = true; }}>{t(!pool.encrypted && opensAgain(pool) ? "pool-open-normally" : "pool-close-read-only")}</Button>
            {/if}
            {#if canOpenReadOnly(pool)}
              <Button size="md" onclick={() => openReadOnly(pool)}>{t("pool-open-read-only")}</Button>
            {/if}
            {#if hasOtherDisks(pool)}
              <Button variant="primary" size="md" onclick={() => { useDisksPool = pool; useDisksOpen = true; }}>{t("pool-use-disks")}</Button>
            {/if}
          </div>
        {/if}

        {#each pool.lockReason === "rebuilding" || hasOtherDisks(pool) || isSuspended(pool) || (pool.kind === "btrfs" && classicRebuild?.kind === "rebuild") ? [] : [...new Set(pool.replaceable)].filter((id) => pool.secondCopy !== "damaged" || id !== pool.unprovenDisk).sort((a, b) => Number(!!member(a)) - Number(!!member(b))) as id, i (`${id}-${i}`)}
          <div class="callout danger">
            <Icon name="triangle-alert" size={16} />
            <div class="callout-body">
              <strong>{memberTitle(id)}</strong>
              <span>{memberProblem(pool, id)}</span>
            </div>
            {#if scrubNeeded(pool, id)}
              <Button target={memberTitle(id)} variant="primary" size="md" disabled={scrubNeeded(pool, id)?.running} onclick={() => quietly("pool-check-run", { pool: pool.name, kind: "scrub" }, t("check-started"))}>{t("check-now")}</Button>
            {:else if canReplace(pool, id)}
              <Button target={memberTitle(id)} variant="primary" size="md" icon="arrow-right-left" onclick={() => startReplace(pool, id)}>{t("pool-replace")}</Button>
            {/if}
          </div>
        {/each}

        {#if pool.secondCopy && !isReturnedAlone(pool)}
          <div class="callout {pool.secondCopy === "updating" || pool.secondCopy === "checking" ? "warning" : "danger"}">
            <Icon name="triangle-alert" size={16} />
            <div class="callout-body">
              <strong>{t(`pool-second-copy-${pool.secondCopy}`)}</strong>
              <span>{t(`pool-second-copy-${pool.secondCopy}-hint`, { serial: pool.unprovenDisk ? shortId(pool.unprovenDisk) : "" })}</span>
            </div>
            {#if !replacementPending(pool) && pool.secondCopy === "damaged" && pool.unprovenDisk && pool.replaceable.includes(pool.unprovenDisk)}
              {@const away = pool.unprovenDisk}
              <Button size="md" icon="arrow-right-left" onclick={() => startReplace(pool, away)}>{t("pool-replace")}</Button>
            {/if}
          </div>
        {/if}

        {#if pool.replaceInterrupted && pool.lockReason !== "rebuilding" && classicRebuild?.kind !== "rebuild"}
          {@const parityOnly = pool.replaceable.length === 1 && pool.replaceable[0] === pool.parity?.disk}
          <div class="callout danger">
            <Icon name="triangle-alert" size={16} />
            <div class="callout-body">
              <strong>{t("pool-unfinished-title")}</strong>
              <span>{t(pool.kind !== "array" ? "pool-unfinished" : pool.health === "online" || parityOnly ? "array-unfinished-open" : "array-unfinished")}</span>
            </div>
          </div>
        {/if}

        {#if pool.goneFiles && !pool.replaceInterrupted}
          {@const gone = Object.entries(pool.goneFiles)}
          <div class="callout danger">
            <Icon name="triangle-alert" size={16} />
            <div class="callout-body">
              <strong>{t("array-gone-title", { count: gone.reduce((sum, [, n]) => sum + n, 0) })}</strong>
              <span>{t("array-gone", { disks: gone.map(([id, n]) => `${shortId(id)} (${n})`).join(", ") })}</span>
            </div>
            <Button size="md" onclick={() => { gonePool = pool; goneOpen = true; }}>{t("array-gone-update")}</Button>
          </div>
        {/if}

        {#if pool.notRestored}
          <div class="callout warning">
            <Icon name="triangle-alert" size={16} />
            <div class="callout-body">
              <strong>{t("array-not-restored-title", { count: pool.notRestored })}</strong>
              <span>{t("array-not-restored")}</span>
            </div>
            <Button size="md" icon="download" onclick={() => saveNotRestored(pool)}>{t("array-not-restored-list")}</Button>
            <Button size="md" onclick={() => quietly("array-not-restored-dismiss", { pool: pool.name }, t("array-not-restored-dismissed"))}>{t("array-not-restored-dismiss")}</Button>
          </div>
        {/if}

        {#if (closed || isSuspended(pool)) && !pool.lockReason && !(pool.kind === "array" && pool.replaceInterrupted)}
          {@const missingIds = classicMemberDisks.filter((e) => !e.disk).map((e) => shortId(e.id))}
          {@const silentIds = !isSuspended(pool) && storage.disks.some((d) => d.silent) ? classicMemberDisks.filter((e) => !e.disk || e.disk.silent).map((e) => shortId(e.id)) : []}
          <div class="callout danger">
            <Icon name="triangle-alert" size={16} />
            <div class="callout-body">
              <strong>{t(isSuspended(pool) ? "pool-suspended-title" : "pool-unavailable-title")}</strong>
              <span>
                {isSuspended(pool)
                  ? t("pool-suspended")
                  : silentIds.length > 0
                  ? `${t("pool-unavailable-silent", { disks: silentIds.join(", ") })}${pool.kind === "zfs" ? ` ${t("pool-unavailable-silent-later")}` : ""}`
                  : missingIds.length > 0
                  ? t("pool-unavailable-missing", { count: missingIds.length, disks: missingIds.join(", ") })
                  : t(pool.kind === "zfs" ? "pool-zfs-reconnecting" : "pool-unavailable-reconnecting")}
              </span>
            </div>
            {#if canOpenReadOnly(pool)}
              <Button size="md" onclick={() => openReadOnly(pool)}>{t("pool-open-read-only")}</Button>
            {/if}
          </div>
        {/if}

        {#if pool.health === "degraded" && pool.kind === "array" && !pool.lockReason && !pool.replaceInterrupted && !closed}
          <div class="callout danger">
            <Icon name="triangle-alert" size={16} />
            <div class="callout-body">
              <strong>{t("pool-degraded-unprotected")}</strong>
              <span>{t(pool.parity?.mode === "snapraid" && pool.disks.filter((id) => !member(id)).length === 1 ? "array-disk-missing-parity" : "array-disk-missing-hint")}</span>
            </div>
          </div>
        {:else if pool.health === "degraded" && pool.replaceable.length === 0 && !pool.lockReason && !pool.secondCopy && !classicRebuild}
          {@const unused = pool.kind === "zfs" && pool.layout !== "single" && allConnected(pool)}
          <div class="callout danger">
            <Icon name="triangle-alert" size={16} />
            <div class="callout-body">
              <strong>{t(unused ? "pool-disk-unused" : "pool-degraded-unprotected")}</strong>
              <span>{t(unused ? "pool-disk-unused-hint" : "pool-degraded-unprotected-hint")}</span>
            </div>
          </div>
        {/if}

        {#if pool.parity?.mode === "none"}
          <div class="callout warning">
            <Icon name="triangle-alert" size={16} />
            <div class="callout-body">
              <strong>{t("array-no-parity")}</strong>
              <span>{t("array-no-parity-hint")}</span>
              {#if pool.parity.disk}<span>{t("array-no-parity-old")}</span>{/if}
              {#if pool.parity.disk && !allConnected(pool)}<span>{t("array-parity-disk-missing")}</span>
              {:else if pool.health === "online" && !parityDisksFor(pool).length}<span>{t("array-parity-needs-disk", { size: bytes(largestDisk(pool)) })}</span>{/if}
            </div>
            {#if pool.health === "online" && parityDisksFor(pool).length}
              <Button size="md" onclick={() => startParity(pool)}>{t("array-parity-setup")}</Button>
            {/if}
          </div>
        {:else if pool.parity?.mode === "snapraid" && !pool.parity.lastSync}
          <div class="callout warning">
            <Icon name="triangle-alert" size={16} />
            <div class="callout-body">
              <strong>{t("array-parity-pending")}</strong>
              <span>{t("array-parity-pending-hint")}</span>
            </div>
          </div>
        {/if}

        <!-- Capacity Card -->
        {#if !locked}
          <div class="card">
            <div class="card-head-row">
              <span class="card-kicker">{t("pool-capacity")}</span>
              {#if !closed}<span class="kicker-meta">{t("pool-used-percent", { percent: pct })}</span>{/if}
            </div>
            {#if closed}
              <p class="muted">{t("pool-size-closed")}</p>
            {:else}
              <div class="cap-headline">
                <strong>{bytes(pool.usedBytes)}</strong>
                <span>{t("pool-of-usable", { size: bytes(pool.sizeBytes) })}</span>
              </div>
              {#if classicSegments.length > 0}
                <div class="seg-bar" aria-label={t("pool-usage", { used: bytes(pool.usedBytes), size: bytes(pool.sizeBytes) })}>
                  {#each classicSegments as seg (seg.id)}
                    <span style:width="{seg.percent}%" style:background={seg.color}></span>
                  {/each}
                </div>
                <div class="seg-legend">
                  {#each classicSegments as seg (seg.id)}
                    <span class="seg-item">
                      <span class="seg-dot" style:background={seg.color}></span>
                      <span>{seg.label} ({bytes(seg.bytes)})</span>
                    </span>
                  {/each}
                </div>
              {:else}
                <Meter label={pool.name} value={pool.usedBytes} max={Math.max(pool.sizeBytes, 1)} />
              {/if}
            {/if}
          </div>
        {/if}

        {#if fullPool && oldest}
          {#key oldest.dataset + "@" + oldest.name}
            <div class="callout warning">
              <Icon name="triangle-alert" size={16} />
              <div class="callout-body"><span>{t("smart-full-snapshots")}</span></div>
              {#if openBackups}<Button variant="ghost" onclick={openBackups}>{t("overview-next-step-backups-action")}</Button>{/if}
              <DatasetActions dataset={oldest.dataset} snapshot={oldest.name} oldest zfs={pool.kind === "zfs"}
                onchanged={() => { snapshotRefresh++; onchanged(); }} />
            </div>
          {/key}
        {/if}

        {#if classicMemberDisks.length > 0}
          <div class="card">
            <div class="card-head-row">
              <span class="card-kicker">{t("pool-member-disks")}</span>
              <span class="kicker-meta">{t("overview-bays-count", { count: memberDisks.length })} · {bytes(memberDisks.reduce((sum, d) => sum + (d.sizeBytes ?? 0), 0))}</span>
            </div>
            <MemberDisks disks={memberDisks} onshow={(d) => d.diskId && openDiskSmart(d.diskId)} />
          </div>
        {/if}

        {#if !locked}
          <div class="card">
            <div class="card-head-row">
              <span class="card-kicker">{closed ? t("pool-datasets") : t("pool-folders-count", { count: pool.datasets.length })}</span>
              <div class="btn-group">
                {#if openShares && pool.health === "online" && pool.datasets.length && !storage.shares.length}
                  <Button variant="ghost" size="md" icon="share-2" onclick={openShares}>{t("pool-open-shares")}</Button>
                {/if}
                {#if pool.datasets.length > 4}
                  <Button variant="ghost" size="md" onclick={() => (activeTab = "folders")}>{t("pool-view-all")}</Button>
                {/if}
                {#if !closed && !isSuspended(pool) && !pool.lockReason}
                  <Button variant="ghost" size="md" icon="plus" onclick={() => startDataset(pool)}>{t("dataset-new")}</Button>
                {/if}
              </div>
            </div>
            {#if pool.datasets.length === 0}
              <p class="muted">{closed ? t("pool-unavailable-folders") : t("dataset-hint")}</p>
            {:else}
              <div class="rows-flush">
                {#each pool.datasets.slice(0, 4) as dataset (dataset.name)}
                  <Row
                    icon="folder"
                    title={dataset.name.split("/").slice(1).join("/")}
                    subtitle={dataset.path}
                    onclick={() => (activeTab = "folders")}
                  >
                    {#snippet trailing()}
                      {#if dataset.usedBytes}<span class="muted tabular">{bytes(dataset.usedBytes)}</span>{/if}
                    {/snippet}
                  </Row>
                {/each}
              </div>
            {/if}
          </div>
        {/if}
      {:else if activeTab === "disks"}
        <div class="card">
          <div class="card-head-row">
            <h3>{t("pool-member-disks")}</h3>
            {#if !locked && !closed && poolChanges.some((c) => !SIDE_CHANGES.includes(c.mode))}
              <Button variant="primary" size="md" icon="plus" onclick={() => startAddDisk(pool)}>{t("pool-add-disk")}</Button>
            {/if}
          </div>
          <div class="rows-flush">
            {#each classicMemberDisks as entry, i (`${entry.id}-${i}`)}
              {@const d = entry.disk}
              <Row
                title={d ? driveName(d.disk, t) : memberTitle(entry.id)}
                subtitle={d
                  ? [bytes(d.disk.sizeBytes), transportName(d.disk.transport), d.disk.serial, diskRoleInClassicPool(pool, d)].filter(Boolean).join(" · ")
                  : memberProblem(pool, entry.id)}
                onclick={d ? () => openDiskSmart(d.disk.id) : undefined}
              >
                {#snippet leading()}{#if d}<DriveIcon disk={d.disk} size={28} named />{:else}<Icon name="hard-drive" size={18} />{/if}{/snippet}
                {#snippet trailing()}
                  {#if d?.disk.temperatureCelsius != null}<span class="muted tabular">{d.disk.temperatureCelsius} °C</span>{/if}
                  {#if d?.disk.asleep}<Badge>{t("disk-asleep")}</Badge>{/if}
                  {#if d}
                    <Badge tone={diskState(d).tone}>{diskState(d).label}</Badge>
                  {:else}
                    <Badge tone="error">{t("import-missing")}</Badge>
                  {/if}
                  {#if canReplace(pool, entry.id)}
                    <Button target={d ? [driveName(d.disk, t), d.disk.serial].filter(Boolean).join(" · ") : memberTitle(entry.id)} variant="primary" size="md" onclick={() => startReplace(pool, entry.id)}>{t("pool-replace")}</Button>
                  {/if}
                {/snippet}
              </Row>
            {/each}
          </div>
        </div>

        {#if pool.vdevs.length}
          <div class="card">
            <h3>{t("pool-topology")}</h3>
            <div class="rows-flush">
              {#each pool.vdevs as vdev (vdev.name)}
                <Row
                  icon={vdev.role === "cache" ? "zap" : vdev.role === "special" ? "layers" : "hard-drive"}
                  title={t(`vdev-role-${vdev.role}`, { kind: vdevTitle(vdev.kind, vdev.disks.length) })}
                  subtitle={vdevDisks(vdev.disks)}
                >
                  {#snippet trailing()}
                    {#if vdev.role === "cache"}
                      {@const disk = storage.disks.find((d) => d.byId === vdev.disks[0])}
                      {#if disk && !isSuspended(pool)}
                        <Button target={vdevDisks(vdev.disks)} size="md" onclick={() => startChange(pool, "remove-cache", disk.disk.id)}>{t("pool-cache-remove")}</Button>
                      {/if}
                    {/if}
                  {/snippet}
                </Row>
              {/each}
            </div>
          </div>
        {/if}
      {:else if activeTab === "folders"}
        <div class="card">
          <div class="card-head-row">
            <h3>{t("pool-datasets")}</h3>
            {#if !locked}
              <div class="btn-group">
                {#if openShares && pool.health === "online" && pool.datasets.length}
                  <Button variant="ghost" size="md" icon="share-2" onclick={openShares}>{t("pool-open-shares")}</Button>
                {/if}
                {#if !closed && !isSuspended(pool) && !pool.lockReason}
                  <Button variant="primary" size="md" icon="plus" onclick={() => startDataset(pool)}>{t("dataset-new")}</Button>
                {/if}
              </div>
            {/if}
          </div>
          {#if pool.datasets.length === 0}
            <p class="muted">{t("dataset-hint")}</p>
          {:else}
            <div class="rows-flush">
              {#each pool.datasets as dataset (dataset.name)}
                <Row icon="folder" title={dataset.name.split("/").slice(1).join("/")} subtitle={dataset.path}>
                  {#snippet trailing()}
                    {#if dataset.usedBytes}<span class="muted tabular">{bytes(dataset.usedBytes)}</span>{/if}
                    {#if pool.kind !== "array" && !dataset.folder && !locked && !isSuspended(pool) && (dataset.setAside ? !pool.datasets.some((d) => d.setAside && dataset.name.startsWith(d.name + "/")) : dataset.name.split("/").length === 2)}
                      <DatasetActions dataset={dataset.name} path={dataset.path} zfs={pool.kind === "zfs"} setAside={dataset.setAside} {onchanged} />
                    {/if}
                  {/snippet}
                </Row>
              {/each}
            </div>
          {/if}
        </div>
      {:else if activeTab === "details"}
        <div class="card">
          <h3>{t("ui-smart-pool-technical-details")}</h3>
          <div class="kv-grid">
            <div class="kv"><span>{t("pool-fact-filesystem")}</span><strong>{t(`kind-${pool.kind}`)}</strong></div>
            <div class="kv"><span>{t("pool-layout")}</span><strong>{t(`layout-${pool.layout}`)}</strong></div>
            <div class="kv"><span>{t("pool-fact-data-disks")}</span><strong>{dataDisks(pool)}</strong></div>
            <div class="kv"><span>{t("pool-fact-path")}</span><strong class="mono">{pool.path}</strong></div>
            <div class="kv">
              <span>{t("pool-fact-encryption")}</span>
              <strong>{t(pool.encrypted ? (pool.tpmAutoUnlock ? "pool-encryption-tpm" : "pool-encryption-manual") : "pool-encryption-off")}</strong>
            </div>
            {#if pool.parity}
              <div class="kv">
                <span>{t("pool-parity")}</span>
                <strong>{t(pool.parity.mode !== "snapraid" ? "array-unprotected" : pool.parity.lastSync ? "array-parity-snapraid" : "array-parity-pending")}</strong>
              </div>
            {/if}
          </div>
          {#if pool.encrypted && !pool.adopted && !isSuspended(pool)}
            <div class="detail-actions">
              <Button size="md" onclick={() => { resealPool = pool; resealOpen = true; }}>{t("pool-reseal-tpm")}</Button>
              {#if pool.passphrase}<PoolKeys {pool} button {onchanged} />{/if}
            </div>
          {/if}
        </div>

        {#if pool.checks.length}
          <div class="card">
            <h3>{t("pool-checks")}</h3>
            <div class="rows-flush">
              {#each pool.checks as check (check.kind)}
                {@const tone = check.running ? "" : check.lastResult === "failed" ? "bad-icon" : check.lastResult === "repaired" ? "warn-icon" : "plain-icon"}
                <Row title={t(`check-${check.kind}`)} subtitle={checkStatus(check)}>
                  {#snippet leading()}<span class={tone}><Icon name={check.kind === "sync" ? "refresh-cw" : "scan-search"} size={18} /></span>{/snippet}
                  {#snippet trailing()}
                    {#if !isSuspended(pool)}
                      <Select
                        label={t("check-schedule", { check: t(`check-${check.kind}`) })}
                        value={check.schedule}
                        options={schedules}
                        onchange={(schedule) => quietly("pool-check-set", { pool: pool.name, kind: check.kind, schedule }, t("check-schedule-saved"))}
                      />
                    {/if}
                    {#if pool.health === "online"}
                      <Button size="md" disabled={check.running} onclick={() => quietly("pool-check-run", { pool: pool.name, kind: check.kind }, t("check-started"))}>{t("check-now")}</Button>
                    {/if}
                  {/snippet}
                </Row>
              {/each}
            </div>
          </div>
        {/if}

        {#if !locked && poolChanges.length}
          <div class="card">
            <h3>{t("pool-management")}</h3>
            <div class="rows-flush">
              <Row
                icon="sliders-horizontal"
                title={t("pool-change")}
                subtitle={t(pool.adopted ? "pool-management-adopted-hint" : "pool-management-hint")}
                onclick={() => choose(pool)}
              />
            </div>
          </div>
        {/if}
      {/if}
    {:else}
      <div class="empty-state">
        <Icon name={poolsConfirmedEmpty ? "database" : unavailable && !busy && !starting ? "triangle-alert" : "clock"} size={28} />
        <h2>
          {poolsConfirmedEmpty
            ? t("pools-none")
            : pending || smart?.activity
              ? t("ui-pools-change-in-progress")
              : unavailable
                ? problem
                : t("loading")}
        </h2>
        <p class="muted">
          {poolsConfirmedEmpty
            ? noPoolsHint
            : pending || smart?.activity
              ? (activityText(smart?.activity?.progress) || t("ui-pools-storage-change-in-progress"))
              : starting || busy || offline
                ? t("storage-updates-itself")
              : late
                ? t("storage-late-hint")
              : unavailable
                ? t("ui-pools-check-the-storage-service-and-disk")
                : t("ui-pools-checking-burn-in-status")}
        </p>
        {#if poolsConfirmedEmpty && (empty.length > 0 || enabled)}
          <Button variant="primary" size="lg" icon="plus" onclick={() => triggerNewPool()}>{t("pools-new")}</Button>
        {:else if unavailable}
          <Button size="md" onclick={() => refresh(true)}>{t("ui-pools-retry")}</Button>
        {/if}
      </div>
    {/if}
  </main>
</SplitView>

{#if selectedClassic && classicRebuild}
  <Dialog bind:open={rebuildOpen} title={classicRebuild.title}>
    <div class="rebuild-dialog">
      <p class="muted">{classicRebuild.reassurance}</p>
      {#if classicRebuild.percent != null}
        <div class="rebuild-meter">
          <div class="rebuild-meter-head">
            <strong>{t("pool-progress-complete", { percent: classicRebuild.percent })}</strong>
            {#if classicRebuild.eta || classicRebuild.speed}
              <span class="muted">
                {[classicRebuild.eta ? t("pool-progress-left", { time: classicRebuild.eta }) : "", classicRebuild.speed ?? ""].filter(Boolean).join(" · ")}
              </span>
            {/if}
          </div>
          <Meter label={classicRebuild.title} value={classicRebuild.percent} max={100} />
        </div>
      {/if}
      <div class="rebuild-detail-box">
        <span class="metric-label">{t("pool-progress-status")}</span>
        <p>{classicRebuild.detail}</p>
      </div>
    </div>
    {#snippet actions()}
      <Button autofocus onclick={() => (rebuildOpen = false)}>{t("close")}</Button>
    {/snippet}
  </Dialog>
{/if}

{#if smartDiskModal}
  <DiskDetails
    bind:open={smartDiskModalOpen}
    disk={smartDiskModal}
    burnIn={burnInOf(smartDiskModal.disk.id)}
    onchanged={() => {
      void refresh(true);
      onchanged();
    }}
  />
{/if}

<Dialog bind:open={choosing} title={t("pools-new")}>
  <Row title={t("ui-smart-pool-smart-pool")} subtitle={t("ui-pools-choose-protection-for-each-folder")} icon="layers" onclick={() => { choosing = false; openSmart({ kind: "create" }); }} />
  <Row title={t("ui-pools-classic-pool")} subtitle={t("ui-pools-use-one-layout-for-the-whole")} icon="database" onclick={() => { choosing = false; startPool(); }} />
  <Row title={t("ui-pools-import-smart-pool")} subtitle={t("smart-found-row")} icon="folder" onclick={() => { choosing = false; openSmart({ kind: "import" }); }} />
  {#snippet actions()}<Button autofocus onclick={() => (choosing = false)}>{t("cancel")}</Button>{/snippet}
</Dialog>

{#if draft}
  {#await people ?? accounts}
    <p role="status">{t("loading")}</p>
  {:then loaded}
  <SmartChange {draft} accounts={loaded} {stamp} disks={storage.disks} current={items.find((p) => p.pool === draft?.pool?.pool)} enabled={(draft?.pool ? enabled : free) && !(draft.kind === "scrub" && checks.some((p) => p.pool === draft?.pool?.pool))} storageBusy={unavailable && (busy || late)} {refresh} {remember} {forget} {setup} {openApps} {openVms} close={closeSmart} />
  {:catch error}
    <Dialog open dismissible={false} title={t("users-unavailable")}>
      <p>{describe(error)}</p>
      {#snippet actions()}
        <Button onclick={closeSmart}>{t("cancel")}</Button>
        <Button onclick={() => people = loadAccounts()}>{t("startup-retry")}</Button>
      {/snippet}
    </Dialog>
  {/await}
{/if}

<ChangeDialog
  bind:open={creating}
  guard={stamp}
  title={t("pools-new")}
  reviewTitle={t("pool-review-title", { count: chosen.length, name })}
  confirm={t("pool-create-confirm", { count: chosen.length })}
  destructive
  done={t("pool-created", { name })}
  request={() =>
    NAME.test(name) &&
    disksOk &&
    chosen.every((id) => empty.some((d) => d.disk.id === id)) &&
    (!encryptPool || (Boolean(prepId) && prepConfirmed))
      ? {
          operation: "pool-create",
          params: {
            kind,
            name,
            layout,
            disks: chosen,
            ...(encryptPool ? { encrypted: true, tpmAutoUnlock, prepId } : {}),
          },
        }
      : null}
  ondone={() => {
    deleted = "";
    onchanged();
  }}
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
              <input type="radio" name="pool-disk" checked={chosen[0] === d.disk.id} onchange={() => (chosen = [d.disk.id])} />
            {:else}
              <input type="checkbox" checked={chosen.includes(d.disk.id)} onchange={() => toggle(d.disk.id)} />
            {/if}
            <span class="model">{driveName(d.disk, t)}</span>
            <span class="detail">{[bytes(d.disk.sizeBytes), transportName(d.disk.transport), d.disk.serial, distinctId(d.disk)].filter(Boolean).join(" · ")}</span>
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
  request={() =>
    datasetPool &&
    NAME.test(datasetName) &&
    (!quota || (/^[1-9]\d*$/.test(quota) && Number(quota) <= 1048576))
      ? {
          operation: "dataset-create",
          params: { pool: datasetPool.name, name: datasetName, ...(quota ? { quotaGiB: Number(quota) } : {}) },
        }
      : null}
  ondone={onchanged}
>
  {#snippet form()}
    <div class="form">
      <TextField label={t("dataset-name")} bind:value={datasetName} hint={t("dataset-hint")} error={datasetName && !NAME.test(datasetName) ? t("name-invalid") : undefined} />
      {#if datasetPool?.kind === "zfs"}
        <TextField label={t("ui-pools-dataset-quota-in-gib-optional")} bind:value={quota} hint={t("ui-pools-includes-snapshots-replication-requires-a-finite")} error={quota && (!/^[1-9]\d*$/.test(quota) || Number(quota) > 1048576) ? t("dataset-quota-invalid", { max: "1048576" }) : undefined} />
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
  backgroundOnSteps={["syncing"]}
  backgroundNotice={t("array-parity-background")}
  request={() => (parityDisk && (!parityPool?.parity?.encrypted || parityPassphrase) ? parityRequest() : null)}
  prepare={async () =>
    parityPool?.parity?.encrypted
      ? parityRequest((await api.arrayKey(parityPool.name, parityPassphrase)).prepId)
      : parityRequest()}
  ondone={onchanged}
>
  {#snippet form()}
    <div class="form">
      <p class="intro">{t("array-parity-intro")}</p>
      <fieldset>
        <legend>{t("array-parity-disk")}</legend>
        {#each parityPool ? parityDisksFor(parityPool) : [] as d (d.disk.id)}
          <label class="disk">
            <input type="radio" name="parity-disk" value={d.disk.id} bind:group={parityDisk} />
            <span class="model">{driveName(d.disk, t)}</span>
            <span class="detail">{[bytes(d.disk.sizeBytes), transportName(d.disk.transport), d.disk.serial, d.disk.id === parityPool?.parity?.disk && t("array-parity-old-disk")].filter(Boolean).join(" · ")}</span>
          </label>
        {/each}
      </fieldset>
      {#if parityPool?.parity?.encrypted}
        <TextField label={t("unlock-passphrase")} type="password" autocomplete="off" bind:value={parityPassphrase} hint={t("array-parity-passphrase-hint")} />
      {/if}
    </div>
  {/snippet}
</ChangeDialog>

<ChangeDialog
  bind:open={goneOpen}
  title={t("array-gone-confirm", { name: gonePool?.name ?? "" })}
  confirm={t("array-gone-update")}
  destructive
  done={t("check-started")}
  warning={t("array-gone-warning")}
  request={() => (gonePool ? { operation: "pool-check-run", params: { pool: gonePool.name, kind: "sync", anyway: true } } : null)}
  ondone={onchanged}
/>

<UnlockDialog
  bind:open={unlockOpen}
  title={t("pool-unlock-title", { name: unlockPool?.name ?? "" })}
  body={unlockPool?.passphrase === "lost" ? t("pool-unlock-lost") : unlockPool?.encrypted && !unlockPool?.adopted ? t("pool-unlock-encrypted-body") : t("pool-unlock-body")}
  confirm={t("pool-unlock-confirm")}
  label={unlockPool?.adopted ? undefined : t(unlockPool?.passphrase === "lost" ? "boot-recovery-key" : "pool-key-or-passphrase")}
  hint={unlockPool?.adopted ? undefined : ""}
  unlock={(secret) => (unlockPool?.encrypted && unlockPool?.kind !== "array" ? api.unlockEncryptedPool(unlockPool.name, secret) : api.unlockPool(unlockPool?.name ?? "", secret))}
  ondone={() => {
    if (unlockPool?.passphrase === "lost") newKeys = unlockPool.name;
    onchanged();
  }}
/>

<UnlockDialog
  bind:open={resealOpen}
  title={t("pool-reseal-title", { name: resealPool?.name ?? "" })}
  body={t("pool-reseal-body")}
  confirm={t("pool-reseal-confirm")}
  label={t("boot-recovery-key")}
  hint=""
  unlock={(key) => api.resealPoolTpm(resealPool?.name ?? "", key)}
  ondone={() => {
    showToast("success", t("pool-reseal-done", { name: resealPool?.name ?? "" }));
    onchanged();
  }}
/>

<Dialog bind:open={recoveryModalOpen} wide dismissible={false} title={t("pool-recovery-title")}>
  <div class="form">
    <p class="enc-warning">{t("pool-recovery-warning")}</p>
    <div class="recovery-key-box"><code>{recoveryKey}</code></div>
    <div class="enc-key-row">
      <Button variant="ghost" icon="copy" onclick={copyRecoveryKey}>{t("pool-recovery-copy")}</Button>
      <Button variant="ghost" icon="download" onclick={downloadRecoveryKey}>{t("pool-recovery-download")}</Button>
    </div>
    <TextField label={t("pool-recovery-confirm-label")} bind:value={confirmLastTwo} hint={t("pool-recovery-confirm-hint")} error={recoveryError || undefined} />
  </div>
  {#snippet actions()}
    <Button onclick={() => (recoveryModalOpen = false)}>{t("cancel")}</Button>
    <Button variant="primary" disabled={confirmingKey} invalid={!confirmLastTwo.trim()} onclick={confirmKey}>{t("pool-recovery-confirm-btn")}</Button>
  {/snippet}
</Dialog>

<ChangeDialog
  icon="hard-drive"
  bind:open={useDisksOpen}
  guard={stamp}
  title={t("pool-use-disks-title", { name: useDisksPool?.name ?? "" })}
  confirm={t("pool-use-disks-confirm")}
  done={t("pool-use-disks-done", { name: useDisksPool?.name ?? "" })}
  request={() => (useDisksPool ? { operation: "pool-use-disks", params: { pool: useDisksPool.name } } : null)}
  ondone={onchanged}
/>

<ChangeDialog
  icon="hard-drive"
  bind:open={readOnlyOpen}
  guard={stamp}
  title={t("pool-open-read-only-title", { name: readOnlyPool?.name ?? "" })}
  confirm={t("pool-open-read-only-confirm")}
  done={t("pool-open-read-only-done", { name: readOnlyPool?.name ?? "" })}
  request={() => (readOnlyPool ? { operation: "pool-open-read-only", params: { pool: readOnlyPool.name } } : null)}
  ondone={onchanged}
/>

<UnlockDialog
  bind:open={readOnlyKeyOpen}
  title={t("pool-open-read-only-title", { name: readOnlyPool?.name ?? "" })}
  body={readOnlyPool?.older?.split
    ? t("pool-open-read-only-split", { disk: shortId(readOnlyPool.older.split.shown) })
    : `${t("pool-open-read-only-body", { name: readOnlyPool?.name ?? "" })}${readOnlyPool?.older ? ` ${olderState(null)}` : ""}`}
  confirm={t("pool-open-read-only-confirm")}
  hint=""
  unlock={(secret) => api.unlockEncryptedPool(readOnlyPool?.name ?? "", secret, true)}
  ondone={onchanged}
/>

<ChangeDialog
  icon="hard-drive"
  bind:open={readOnlyEnd}
  guard={stamp}
  title={t(`${readOnlyEnding}-title`, { name: readOnlyPool?.name ?? "" })}
  confirm={t(`${readOnlyEnding}-confirm`)}
  done={t(`${readOnlyEnding}-done`, { name: readOnlyPool?.name ?? "" })}
  request={() => (readOnlyPool ? { operation: "pool-close-read-only", params: { pool: readOnlyPool.name } } : null)}
  ondone={onchanged}
/>

<ChangeDialog
  bind:open={replaceOpen}
  guard={stamp}
  title={t("pool-replace-title", { name: replacePool?.name ?? "" })}
  reviewTitle={t("pool-replace-review", { name: replacePool?.name ?? "" })}
  confirm={t("pool-replace-confirm")}
  destructive
  done={t("pool-replaced", { name: replacePool?.name ?? "" })}
  backgroundOnSteps={["resilvering", "balancing", "replace-rebuild"]}
  backgroundNotice={t("pool-replace-background")}
  request={() =>
    replacePool && replaceOld && replaceCandidates.some((d) => d.disk.id === replaceNew) && (!replaceEncrypted || replaceKey.trim()) && (!replaceArrayEncrypted || replacePassphrase)
      ? replaceRequest()
      : null}
  prepare={prepareReplace}
  ondone={() => {
    replacing = replacePool?.name ?? "";
    void refresh(true);
    onchanged();
  }}
>
  {#snippet form()}
    <div class="form">
      <p class="intro">{t(replacePool?.kind === "array" ? "pool-replace-intro-array" : "pool-replace-intro", { old: memberTitle(replaceOld) })}</p>
      {#if replacePool?.secondCopy === "damaged" && replaceOld === replacePool.unprovenDisk}
        <div class="callout danger">
          <Icon name="triangle-alert" size={16} />
          <div class="callout-body"><span>{t("pool-replace-older-copies")}</span></div>
        </div>
      {/if}
      {#if replacePool && mayBeOlder(replacePool)}
        <div class="callout danger">
          <Icon name="triangle-alert" size={16} />
          <div class="callout-body"><span>{t("pool-newer-on-missing", { disks: replacePool.disks.filter((id) => !member(id)).map(shortId).join(", ") })}</span></div>
        </div>
      {/if}
      <fieldset>
        <legend>{t("pool-replace-with")}</legend>
        {#if !replaceCandidates.length}<p>{t("ops-no-disks")}</p>{/if}
        {#each replaceCandidates as d (d.disk.id)}
          <label class="disk">
            <input type="radio" name="replace-new" value={d.disk.id} bind:group={replaceNew} />
            <span class="model">{driveName(d.disk, t)}</span>
            <span class="detail">{[bytes(d.disk.sizeBytes), transportName(d.disk.transport), d.disk.serial, distinctId(d.disk)].filter(Boolean).join(" · ")}</span>
          </label>
        {:else}
          <p class="hint-text">{t("pool-replace-no-disk")}</p>
        {/each}
      </fieldset>
      {#if replaceEncrypted}
        <TextField label={t("boot-recovery-key")} type="password" autocomplete="off" bind:value={replaceKey} hint={t("pool-replace-key-hint")} />
        <TextField label={t("pool-replace-passphrase")} type="password" autocomplete="off" bind:value={replacePassphrase} hint={t("pool-replace-passphrase-hint")} />
      {:else if replaceArrayEncrypted}
        <TextField label={t("unlock-passphrase")} type="password" autocomplete="off" bind:value={replacePassphrase} hint={t("array-parity-passphrase-hint")} />
      {/if}
    </div>
  {/snippet}
</ChangeDialog>

<Dialog bind:open={chooserOpen} title={t("pool-change-title", { name: changePool?.name ?? "" })}>
  {#if changePool}
    {@const pool = changePool}
    <div class="choices">
      {#each changes(pool) as c, idx (c.mode)}
        {#if c.mode === "delete"}<hr />{:else if c.advanced && !changes(pool)[idx - 1]?.advanced}<p class="group">{t("pool-change-advanced")}</p>{/if}
        <div class:danger={c.mode === "delete"}>
          <Row
            icon={c.icon}
            title={t(c.mode === "attach" ? `pool-change-${attachMode(pool)}` : `pool-change-${c.mode}`)}
            subtitle={t(c.mode === "attach" ? `pool-change-${attachMode(pool)}-why` : c.mode === "release" && !pool.adopted ? "pool-change-release-own-why" : `pool-change-${c.mode}-why`)}
            onclick={() => startChange(pool, c.mode)}
          />
        </div>
      {/each}
    </div>
  {/if}
  {#snippet actions()}<Button autofocus onclick={() => (chooserOpen = false)}>{t("close")}</Button>{/snippet}
</Dialog>

{#if changePool}
  <PoolChange bind:open={changeOpen} mode={changeMode} pool={changePool} {storage} target={changeTarget} onreplace={changePool && replacementPending(changePool) ? undefined : (id) => changePool && startReplace(changePool, id)} onundo={() => (changeMode = "files-undo")} onchanged={() => {
    if (changeMode === "delete") deleted = changePool?.name ?? "";
    onchanged();
  }} />
{/if}

<style>
  .sr { position: absolute; width: 1px; height: 1px; overflow: hidden; clip-path: inset(50%); }

  .mobile-bar {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: var(--enz-space-3);
    padding: var(--enz-space-4) var(--enz-space-6);
    background: var(--enz-surface);
    border-bottom: 1px solid var(--enz-border);
  }
  .mobile-pills {
    display: flex;
    align-items: center;
    gap: var(--enz-space-2);
    overflow-x: auto;
    scrollbar-width: none;
    min-width: 0;
  }
  .mobile-pills::-webkit-scrollbar { display: none; }
  .m-pill {
    display: inline-flex;
    align-items: center;
    gap: 5px;
    height: 28px;
    padding: 0 11px;
    border-radius: var(--enz-radius-full);
    border: 1px solid var(--enz-border);
    background: var(--enz-background);
    color: var(--enz-text-muted);
    font: inherit;
    font-size: var(--enz-text-label);
    font-weight: var(--enz-weight-medium);
    white-space: nowrap;
    cursor: pointer;
    flex: none;
  }
  .m-pill.active {
    background: var(--enz-accent-soft);
    border-color: color-mix(in srgb, var(--enz-accent) 35%, transparent);
    color: var(--enz-accent-ink-on-soft);
    font-weight: var(--enz-weight-semibold);
  }
  .m-pill.warn {
    background: var(--enz-warning-soft);
    border-color: transparent;
    color: var(--enz-tone-warning-fg);
  }

  .list-head {
    padding: var(--enz-space-8) var(--enz-space-7) var(--enz-space-6);
    display: flex;
    flex-direction: column;
    gap: var(--enz-space-4);
    border-bottom: 1px solid var(--enz-border);
  }
  .list-title-row {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: var(--enz-space-4);
  }
  .list-head :global(.segmented) {
    width: 100%;
    display: flex;
  }
  .list-head :global(.segmented button) {
    flex: 1;
    justify-content: center;
  }

  .filters { display: flex; gap: var(--enz-space-2); flex-wrap: wrap; }
  .pill {
    border: 1px solid transparent;
    border-radius: var(--enz-radius-full);
    padding: 3px 10px;
    font: inherit;
    font-size: var(--enz-text-label);
    font-weight: var(--enz-weight-medium);
    background: var(--enz-background);
    color: var(--enz-text-muted);
    cursor: pointer;
  }
  .pill:hover { background: var(--enz-surface-hover); color: var(--enz-text); }
  .pill.active { background: var(--enz-accent-soft); color: var(--enz-accent-ink-on-soft); font-weight: var(--enz-weight-semibold); }
  .pill.warn { background: var(--enz-warning-soft); color: var(--enz-tone-warning-fg); }

  .items {
    flex: 1;
    overflow-y: auto;
    padding: var(--enz-space-5);
    display: flex;
    flex-direction: column;
    gap: var(--enz-space-3);
  }
  .no-matches {
    padding: var(--enz-space-10) var(--enz-space-6);
    text-align: center;
    color: var(--enz-text-muted);
    font-size: var(--enz-text-footnote);
  }
  .rail-section-label {
    margin: var(--enz-space-4) var(--enz-space-2) 0;
    font-size: 11px;
    font-weight: var(--enz-weight-bold);
    letter-spacing: 0.04em;
    text-transform: uppercase;
    color: var(--enz-text-muted);
  }
  .rail-section-label:first-child { margin-top: 2px; }

  .pool-card {
    display: flex;
    flex-direction: column;
    gap: 6px;
    width: 100%;
    padding: 11px 13px;
    border: 1px solid var(--enz-border);
    border-radius: 12px;
    background: var(--enz-background);
    color: inherit;
    font: inherit;
    text-align: start;
    cursor: pointer;
    transition: background var(--enz-motion-fast) ease, border-color var(--enz-motion-fast) ease;
  }
  .pool-card:hover { background: var(--enz-surface-hover); }
  .pool-card.selected {
    background: var(--enz-sidebar-selected-bg);
    border-color: color-mix(in srgb, var(--enz-accent) 42%, transparent);
  }
  .pool-card-top {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: var(--enz-space-3);
  }
  .pool-card-name {
    display: inline-flex;
    align-items: center;
    gap: 6px;
    min-width: 0;
    color: var(--enz-text);
  }
  .pool-card-name strong {
    font-size: 13.5px;
    font-weight: var(--enz-weight-semibold);
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .pool-card-sub {
    display: flex;
    align-items: center;
    gap: 6px;
    font-size: var(--enz-text-label);
    color: var(--enz-text-muted);
  }
  .enc-tag { display: inline-flex; color: var(--enz-text-muted); }
  .mini-bar {
    height: 4px;
    border-radius: var(--enz-radius-full);
    background: color-mix(in srgb, var(--enz-border) 80%, transparent);
    overflow: hidden;
  }
  .mini-bar-fill {
    height: 100%;
    border-radius: var(--enz-radius-full);
    background: var(--enz-accent);
  }
  .pool-card-foot {
    display: flex;
    align-items: center;
    justify-content: space-between;
    font-size: 11.5px;
    color: var(--enz-text-muted);
    font-variant-numeric: tabular-nums;
  }

  .free-card {
    display: flex;
    flex-direction: column;
    gap: 7px;
    padding: 12px 13px;
    border: 1px dashed color-mix(in srgb, var(--enz-accent) 45%, var(--enz-border));
    border-radius: 12px;
    background: color-mix(in srgb, var(--enz-accent-soft) 28%, var(--enz-background));
  }
  .free-card-top { display: flex; align-items: center; justify-content: space-between; gap: var(--enz-space-3); }
  .free-card-top strong { font-size: 13px; font-weight: var(--enz-weight-semibold); overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  .free-card-sub { font-size: var(--enz-text-label); color: var(--enz-text-muted); }
  .free-card-actions { display: flex; align-items: center; gap: var(--enz-space-3); flex-wrap: wrap; margin-top: 2px; }

  .disk-row-item {
    display: flex;
    flex-direction: column;
    gap: 4px;
    width: 100%;
    padding: 9px 11px;
    border: 1px solid transparent;
    border-radius: 10px;
    background: transparent;
    color: inherit;
    font: inherit;
    text-align: start;
    cursor: pointer;
  }
  .disk-row-item:hover { background: var(--enz-overlay-hover); }
  .disk-row-item.selected {
    background: var(--enz-sidebar-selected-bg);
    border-color: color-mix(in srgb, var(--enz-accent) 32%, transparent);
  }
  .disk-row-top { display: flex; align-items: center; justify-content: space-between; gap: var(--enz-space-3); }
  .disk-row-name { display: flex; align-items: center; gap: var(--enz-space-3); min-width: 0; font-size: 13px; font-weight: var(--enz-weight-semibold); }
  .disk-row-name > span { min-width: 0; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  .disk-row-sub { display: flex; align-items: center; justify-content: space-between; gap: var(--enz-space-3); font-size: 11.5px; color: var(--enz-text-muted); font-variant-numeric: tabular-nums; }
  .ok-dot { width: 6px; height: 6px; border-radius: var(--enz-radius-full); background: var(--enz-success); flex: none; }

  .inspector {
    flex: 1;
    min-width: 0;
    overflow-y: auto;
    padding: var(--enz-space-9) var(--enz-space-10) var(--enz-space-12);
    display: flex;
    flex-direction: column;
    gap: var(--enz-space-7);
    background: var(--enz-background);
  }

  .mobile-back {
    display: none;
    align-items: center;
    gap: var(--enz-space-2);
    align-self: flex-start;
    padding: 4px 10px 4px 4px;
    border: 0;
    border-radius: var(--enz-radius-full);
    background: transparent;
    color: var(--enz-accent);
    font: inherit;
    font-weight: var(--enz-weight-medium);
    cursor: pointer;
  }
  .mobile-back:hover { background: var(--enz-overlay-hover); }

  .insp-head {
    flex: none;
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: var(--enz-space-5);
    flex-wrap: wrap;
  }
  .insp-title-row {
    display: flex;
    align-items: center;
    gap: var(--enz-space-3);
    flex-wrap: wrap;
    min-width: 0;
  }
  .insp-title-row h2 {
    margin: 0;
    font-size: var(--enz-text-large-title);
    font-weight: var(--enz-weight-extrabold);
    letter-spacing: -0.02em;
  }
  .insp-actions {
    display: flex;
    align-items: center;
    gap: var(--enz-space-3);
    flex-wrap: wrap;
  }

  .status-pill-btn {
    display: inline-flex;
    align-items: center;
    gap: 6px;
    height: 24px;
    padding: 0 10px;
    border-radius: var(--enz-radius-full);
    border: 1px solid transparent;
    font: inherit;
    font-size: var(--enz-text-label);
    font-weight: var(--enz-weight-semibold);
    cursor: pointer;
    white-space: nowrap;
    transition: filter var(--enz-motion-fast) ease;
  }
  .status-pill-btn.warning {
    background: var(--enz-warning-soft);
    color: var(--enz-tone-warning-fg);
    border-color: color-mix(in srgb, var(--enz-warning) 30%, transparent);
  }
  .status-pill-btn.accent {
    background: var(--enz-accent-soft);
    color: var(--enz-accent-ink-on-soft);
    border-color: color-mix(in srgb, var(--enz-accent) 28%, transparent);
  }
  .status-pill-btn:hover { filter: brightness(0.96); }
  .pill-dot { width: 6px; height: 6px; border-radius: var(--enz-radius-full); background: currentColor; flex: none; }

  .tabs {
    flex: none;
    display: flex;
    align-items: center;
    gap: var(--enz-space-7);
    border-bottom: 1px solid var(--enz-border);
    overflow-x: auto;
    scrollbar-width: none;
  }
  .tabs::-webkit-scrollbar { display: none; }
  .tabs button {
    position: relative;
    display: inline-flex;
    align-items: center;
    gap: 6px;
    padding: 8px 2px 10px;
    border: 0;
    background: transparent;
    color: var(--enz-text-muted);
    font: inherit;
    font-size: var(--enz-text-body);
    font-weight: var(--enz-weight-medium);
    white-space: nowrap;
    cursor: pointer;
  }
  .tabs button:hover { color: var(--enz-text); }
  .tabs button.active {
    color: var(--enz-accent);
    font-weight: var(--enz-weight-semibold);
  }
  .tabs button.active::after {
    content: "";
    position: absolute;
    left: 0;
    right: 0;
    bottom: -1px;
    height: 2px;
    background: var(--enz-accent);
    border-radius: 2px 2px 0 0;
  }
  .tab-count {
    display: inline-flex;
    align-items: center;
    justify-content: center;
    min-width: 18px;
    height: 18px;
    padding: 0 5px;
    border-radius: var(--enz-radius-full);
    background: var(--enz-surface-alt);
    color: var(--enz-text-muted);
    font-size: 11px;
    font-weight: var(--enz-weight-semibold);
  }

  .card {
    flex: none;
    background: var(--enz-surface);
    border: 1px solid var(--enz-border);
    border-radius: 14px;
    padding: var(--enz-space-7) var(--enz-space-8);
    display: flex;
    flex-direction: column;
    gap: var(--enz-space-5);
  }
  .card h3 { margin: 0; font-size: 14px; font-weight: var(--enz-weight-bold); }
  .card-head-row { display: flex; align-items: center; justify-content: space-between; gap: var(--enz-space-4); flex-wrap: wrap; }
  .card-kicker { text-transform: uppercase; font-size: 11px; font-weight: var(--enz-weight-bold); letter-spacing: 0.04em; color: var(--enz-text-muted); }
  .kicker-meta { font-size: var(--enz-text-label); color: var(--enz-text-muted); font-variant-numeric: tabular-nums; }
  .btn-group { display: flex; align-items: center; gap: var(--enz-space-3); flex-wrap: wrap; }

  .cap-headline { display: flex; align-items: baseline; gap: var(--enz-space-3); flex-wrap: wrap; }
  .cap-headline strong { font-size: 24px; font-weight: var(--enz-weight-extrabold); letter-spacing: -0.02em; font-variant-numeric: tabular-nums; }
  .cap-headline span { font-size: var(--enz-text-footnote); color: var(--enz-text-muted); }

  .seg-bar {
    display: flex;
    height: 8px;
    border-radius: var(--enz-radius-full);
    background: var(--enz-surface-alt);
    overflow: hidden;
    gap: 2px;
  }
  .seg-bar span { height: 100%; border-radius: 2px; }
  .seg-legend { display: flex; align-items: center; gap: var(--enz-space-6); flex-wrap: wrap; font-size: var(--enz-text-label); color: var(--enz-text-muted); }
  .seg-item { display: inline-flex; align-items: center; gap: 6px; }
  .seg-dot { width: 8px; height: 8px; border-radius: var(--enz-radius-full); flex: none; }

  .metric-label { font-size: 11px; color: var(--enz-text-muted); }

  .rows-flush { display: flex; flex-direction: column; }
  .rows-flush :global(.row) { padding-inline: 0; }

  .kv-grid { display: grid; grid-template-columns: repeat(3, minmax(0, 1fr)); gap: var(--enz-space-4); }
  .kv {
    display: flex; flex-direction: column; gap: 3px;
    padding: var(--enz-space-4) var(--enz-space-5);
    border-radius: var(--enz-radius-lg);
    background: var(--enz-background);
    border: 1px solid color-mix(in srgb, var(--enz-border) 70%, transparent);
    min-width: 0;
  }
  .kv span { font-size: var(--enz-text-label); color: var(--enz-text-muted); }
  .kv strong { font-size: var(--enz-text-body); font-weight: var(--enz-weight-semibold); overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  .detail-actions { display: flex; gap: var(--enz-space-3); }
  .mono { font-family: var(--enz-font-mono); font-size: 12px; }
  .tabular { font-variant-numeric: tabular-nums; }
  .muted { margin: 0; font-size: var(--enz-text-footnote); color: var(--enz-text-muted); line-height: 1.45; }

  .callout {
    flex: none;
    display: flex;
    align-items: center;
    gap: var(--enz-space-4);
    padding: var(--enz-space-5) var(--enz-space-6);
    border-radius: var(--enz-radius-lg);
    font-size: var(--enz-text-footnote);
    line-height: 1.45;
  }
  .callout.info { background: var(--enz-accent-soft); color: var(--enz-accent-ink-on-soft); }
  .callout.warning { background: var(--enz-warning-soft); color: var(--enz-tone-warning-fg); }
  .callout.danger { background: var(--enz-danger-soft); color: var(--enz-tone-error-fg); }
  .callout-body { flex: 1; min-width: 0; display: flex; flex-direction: column; gap: 2px; }

  .empty-state {
    display: flex;
    flex-direction: column;
    align-items: center;
    justify-content: center;
    text-align: center;
    gap: var(--enz-space-4);
    padding: var(--enz-space-12) var(--enz-space-8);
    color: var(--enz-text-muted);
  }
  .empty-state h2 { margin: 0; color: var(--enz-text); font-size: var(--enz-text-title); }

  .rebuild-dialog { display: flex; flex-direction: column; gap: var(--enz-space-5); color: var(--enz-text); }
  .rebuild-meter { display: flex; flex-direction: column; gap: var(--enz-space-3); }
  .rebuild-meter-head { display: flex; align-items: baseline; justify-content: space-between; gap: var(--enz-space-4); flex-wrap: wrap; font-variant-numeric: tabular-nums; }
  .rebuild-detail-box {
    padding: var(--enz-space-4) var(--enz-space-5);
    border-radius: var(--enz-radius-lg);
    background: var(--enz-background);
    border: 1px solid var(--enz-border);
    display: flex; flex-direction: column; gap: 4px;
  }
  .rebuild-detail-box p { margin: 0; font-size: var(--enz-text-footnote); line-height: 1.45; }

  /* ── Dialog Forms ──────────────────────────────────────────────────── */
  .choices { margin: 0 calc(var(--enz-space-5) * -1); }
  .choices hr { margin: var(--enz-space-3) var(--enz-space-5); border: 0; border-top: var(--enz-stroke-hairline) solid var(--enz-border); }
  .danger :global(.title), .danger :global(.leading) { color: var(--enz-error); }
  .bad-icon { display: flex; justify-content: center; width: 24px; color: var(--enz-error); }
  .plain-icon, .warn-icon { display: flex; justify-content: center; width: 24px; }
  .warn-icon { color: var(--enz-tone-warning-fg); }
  .plain-icon { color: var(--enz-text); }
  .group { margin: var(--enz-space-4) var(--enz-space-5) var(--enz-space-1); font-size: var(--enz-text-footnote); font-weight: var(--enz-weight-medium); color: var(--enz-text-muted); }
  .hint-text, .intro { margin: 0; color: var(--enz-text-muted); }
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
  .enc-notice { padding: var(--enz-space-3); border-radius: var(--enz-shape-row); background: var(--enz-warning-soft); color: var(--enz-text); border-left: 3px solid var(--enz-tone-warning-fg); }
  .enc-warning { margin: 0; padding: var(--enz-space-3) var(--enz-space-4); border-radius: var(--enz-shape-row); background: var(--enz-warning-soft); color: var(--enz-text); border-left: 3px solid var(--enz-tone-warning-fg); font-size: var(--enz-text-footnote); }
  .enc-key-row { display: flex; align-items: center; gap: var(--enz-space-3); flex-wrap: wrap; }
  .recovery-key-box { padding: var(--enz-space-4); border-radius: var(--enz-shape-row); background: var(--enz-surface); border: var(--enz-stroke-hairline) solid var(--enz-border); font-family: ui-monospace, SFMono-Regular, Menlo, monospace; font-size: 0.95rem; letter-spacing: 0.04em; word-break: break-all; user-select: all; }

  @media (max-width: 1080px) {
    .inspector { padding: var(--enz-space-7); }
  }
  @media (max-width: 820px) {
    .mobile-back { display: inline-flex; }
    .inspector { padding: var(--enz-space-6) var(--enz-space-6) var(--enz-space-12); gap: var(--enz-space-6); }
    .card { padding: var(--enz-space-6); }
    .kv-grid { grid-template-columns: repeat(2, minmax(0, 1fr)); }
  }
</style>
