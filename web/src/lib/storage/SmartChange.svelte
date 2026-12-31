<script lang="ts">
  import { suggested, unmatchedAccess } from "./shares";
  import ShareAgain from "./ShareAgain.svelte";
  import { onDestroy, tick, untrack } from "svelte";
  import { api, ApiFailure, finished, runPlanned } from "../api/client";
  import type { Account } from "../api/generated/Account";
  import type { SmartPreset } from "../api/generated/SmartPreset";
  import type { StorageDisk } from "../api/generated/StorageDisk";
  import type { Operation } from "../api/generated/Operation";
  import { Button, Dialog, showToast, TextField } from "../ui";
  import { bytes } from "../format";
  import { currentLocale, t } from "../i18n";
  import { describe, describeOperationError } from "../errors";
  import {
    diskNames,
    protectedSlices,
    holdsFiles,
    paritySetsOn,
    sourceRefusal,
    staysInUse,
    actionLabel,
    allMembersCurrent,
    copiesNewest,
    keepsReturned,
    affected,
    distinctId,
    eligible,
    ensure,
    labels,
    minimum,
    startingGiB,
    nameOf,
    oldDisk,
    presets,
    ready,
    holdMessage,
    takesDisk,
    folderWritable,
    besideLost,
    changeable,
    review,
    same,
    standing,
    writable,
    destroyable,
    type Draft,
    type Pool,
    type Request,
    type Review,
    type Revision,
  } from "./smart";
  import { transportName } from "./roles";
  import { driveName } from "./drives";
  import SmartFound, { type FoundPool } from "./SmartFound.svelte";

  let {
    draft,
    accounts,
    disks,
    stamp,
    current,
    enabled,
    storageBusy,
    refresh,
    remember,
    forget,
    setup,
    openApps,
    openVms,
    close,
  }: {
    draft: Draft;
    accounts: Account[];
    disks: StorageDisk[];
    stamp: string;
    current?: Pool;
    enabled: boolean;
    storageBusy: boolean;
    refresh: (check: boolean) => Promise<boolean>;
    remember: (id: string, preset: SmartPreset | null) => void;
    forget: (id: string) => void;
    setup: (name: string) => void;
    openApps?: () => void;
    openVms?: () => void;
    close: () => void;
  } = $props();
  const { kind, pool: p, folder: f } = untrack(() => draft);
  const original = untrack(() => stamp),
    originalPool = standing(p),
    originalUsers = untrack(() => JSON.stringify(accounts));
  const i = p?.inventory,
    d = p?.decision,
    repair = p?.repair,
    returned = oldDisk(p),
    recover = p?.recovery.action === kind;
  const alertId = $props.id();
  const goBack = kind === "adjudicate" && !!p?.job?.goBack;
  const copies = kind === "adjudicate" && !!p && copiesNewest(p);
  const reconnected = kind === "adjudicate" && p && !copies && allMembersCurrent(p);
  const closedAfter = (d?.folders ?? []).filter((x) => x.affected && !x.olderCopy && (x.layout === "fastMirror" || x.parityP === 2)).map((x) => x.name);
  const title = (goBack ? t("smart-go-back") : copies ? t("smart-copy-newest") : reconnected && d?.apart ? t("smart-bring-together") : reconnected && d?.usableAgain ? t("smart-use-disk-again") : reconnected ? t("smart-reconnected-review") : kind === "expand" ? t("smart-expand") : kind === "discard-fast" ? actionLabel(kind, p, t) : t(labels[kind])) + (p ? " · " + (f?.name ?? nameOf(p)) : "");
  const validName = /^[a-z][a-z0-9_-]{0,31}$/;
  let open = $state(true),
    error = $state(""),
    invalid = $state(false),
    busy = $state(false),
    submitted = $state(false);
  let name = $state(kind === "folder" ? (untrack(() => draft.folderName) ?? "") : ""),
    typed = $state(""),
    phrase = $state(""),
    days = $state("30");
  let selected = $state<string[]>([]),
    preset = $state<SmartPreset | null>(null),
    risk = $state(false),
    agree = $state(false);
  let addChoice = $state<"autogrow" | "spare" | "attach">("spare");
  const lostOnly = $derived(!!p && besideLost(p));
  const lostHere = (area: string) => lostOnly && !!i?.degradedHomes?.includes(area);
  const poolDegradedOrRecovering = $derived(
    Boolean(
      (i && i.health !== "ok" && !lostOnly) ||
        (i?.paritySets ?? []).some(
          (ps) => !lostHere(ps.fs_uuid) && (ps.state !== "ready" || (ps.extra_tiers ?? []).some((t) => t.state !== "ready")),
        ) ||
        (i?.fastMirrorStatus ?? []).some((fm) => !lostHere(fm.fsUuid) && (fm.degraded || !fm.mounted)) ||
        disks.some(
          (d) => i?.members.some((m) => m.disk.id === d.disk.id) && d.disk.health === "failing",
        ) ||
        (p && p.recovery.action && p.recovery.action !== "none" && !lostOnly),
    ),
  );
  const hasParity = $derived(
    Boolean(
      (i?.paritySets ?? []).some(
        (ps) =>
          ps.state === "ready" &&
          (ps.policy?.recipe?.p ?? 1) === 1 &&
          !(i?.cacheAttachments ?? []).some((c) => c.homeId === ps.home_id),
      ),
    ),
  );
  const attachableFolder = $derived.by(() => {
    if (!i || lostOnly) return null;
    for (const area of i.areas) {
      if (area.preset !== "safe" && area.preset !== "superSafe" && area.preset !== "fast") continue;
      if (i.cacheAttachments?.some((c) => c.homeId.replaceAll("-", "") === area.id.replaceAll("-", ""))) continue;
      const onArea = i.folders.filter((f) => f.area === area.id);
      if (onArea.length === 1 && !onArea[0].retainedUntil) {
        const binding = i.bindings.find((b) => b.fs_uuid === area.id);
        if (binding && !binding.striped) return { folder: onArea[0], area, legs: binding.legs };
      }
    }
    return null;
  });
  /** Folders that can't take the new disk because they have their disks in common. */
  const sharing = $derived.by(() => {
    if (!i || lostOnly || attachableFolder) return "";
    const together = i.areas
      .map((area) => i.folders.filter((f) => f.area === area.id && !f.retainedUntil))
      .find((folders) => folders.length > 1);
    return together ? new Intl.ListFormat(currentLocale()).format(together.map((f) => `“${f.name}”`)) : "";
  });
  let newDiskGrowth = $state<Record<"hdd" | "ssd", "grows" | "waits" | "full" | null>>();
  let parityDisks = $state<{ max: number; used: number }>();
  $effect(() => {
    if (addChoice === "autogrow" && growth !== "grows") addChoice = "spare";
  });
  $effect(() => {
    if (kind === "add") {
      if (poolDegradedOrRecovering) {
        addChoice = "spare";
      } else if (attachableFolder) {
        addChoice = "attach";
      } else {
        addChoice = "spare";
      }
    }
  });
  let area = $state(
    ["grow", "folder", "move"].includes(kind)
      ? (untrack(() => draft.area) ?? i?.areas.find((a) => a.id !== f?.area && !untrack(() => lostHere(a.id)))?.id ?? "")
      : "",
  );
  let source = $state(["replace", "rejoin"].includes(kind) ? (repair?.member ?? "") : ""),
    target = $state(""),
    from = $state("");
  const unknown = untrack(() => unmatchedAccess(f?.grants ?? [], accounts,
    (g, a) => g.installationId === p?.revision?.installation && a.sharePassword &&
      a.uid128 === g.accountUid && a.name === g.nameAtGrant));
  const validGrants = untrack(() => f?.grants?.filter(g => !unknown.includes(g)) ?? []);
  let retained = $state(unknown.map(g => g.accountUid));
  const kept = $derived(unknown.filter(g => retained.includes(g.accountUid)));
  let previousVersions = $state(f?.previousVersions ?? true);
  const had = untrack(() => (kind === "share" && !f?.grants?.length ? (draft.people ?? []) : []));
  const earlier = untrack(() => suggested(had, accounts));
  const chosen = untrack(() => earlier.here.filter((h) => accounts.some((a) => a.name === h.name && a.sharePassword)));
  let users = $state(kind === "share" ? [...validGrants.map((g) => g.nameAtGrant), ...chosen.map((h) => h.name)] : []);
  let selectedEditors = $state<string[]>([...validGrants.filter((g) => g.edit), ...(f?.canEdit ? chosen.filter((h) => h.edit) : [])].map((g) => ("name" in g ? g.name : g.nameAtGrant)));
  const accessNames = $derived([...users, ...kept.map(g => g.nameAtGrant)]);
  const editors = $derived([...selectedEditors.filter(name => users.includes(name)), ...kept.filter(g => g.edit).map(g => g.nameAtGrant)]);
  // Agreeing to change the files counts only for the people chosen then.
  const people = $derived(JSON.stringify([users, retained, editors]));
  let mismatch = $state("");
  let replaceFor = $state("");
  let found = $state<FoundPool>();
  let restoreShares = $state(true);
  let planned = $state<{ op: Operation; req: Request; summary: Review }>();
  let back = $state<HTMLElement>(),
    stack = $state<HTMLElement>(),
    changeFiles = $state<HTMLElement>();
  function resetFocus() {
    const button = back?.querySelector("button");
    // Orca can interrupt the live event when focus returns to Cancel.
    // Include the visible warning in that same focus announcement.
    if (invalid && button) {
      button.id = alertId + "-cancel";
      button.setAttribute("aria-labelledby", button.id + " " + alertId);
    }
    button?.focus({ preventScroll: true });
    stack?.scrollTo(0, 0);
  }
  const stoppedDisk = $derived(repair?.stopped ? returned : undefined);
  const empty = $derived(
    disks.filter((x) =>
      kind === "add" && recover
        ? repair?.candidates?.includes(x.disk.id) && (eligible(x) || x.disk.id === returned)
        : eligible(x) || (kind === "add" && x.disk.id === returned))
      .sort((a, b) => Number(a.disk.id === stoppedDisk) - Number(b.disk.id === stoppedDisk)),
  );
  const disk = $derived(empty.find((x) => x.disk.id === selected[0]));
  const growth = $derived(hasParity && disk ? newDiskGrowth?.[disk.disk.rotational ? "hdd" : "ssd"] : undefined);
  const sourceMember = $derived([...(i?.members ?? []), ...(i?.retired ?? [])].find((m) => m.records_guid === source));
  const sources = $derived(recover ? (sourceMember ? [sourceMember] : []) : (i?.members ?? []));
  const resumingErase = kind === "resume" && p?.job?.kind === "smart-pool-destroy";
  const sourceReason = (guid: string) => (recover || !p ? "" : sourceRefusal(kind, p, guid, t));
  const stays = $derived(kind === "replace" && !recover && staysInUse(i, source));
  const spare = $derived(
    i?.members.filter(
      (m) =>
        m.records_guid !== source &&
        (recover || !holdsFiles(i, m.records_guid)) &&
        (!repair || repair.targets?.includes(m.records_guid)),
    ) ?? [],
  );
  // These ask for the password instead of the name.
  const asksPassword = kind === "destroy" || kind === "purge" || kind === "discard-fast";
  let diskKey = $state("");
  const needsDiskKey = $derived(kind === "add" && current?.needsDiskKey);
  let password = $state("");
  const direct = kind === "scrub" || kind === "audit";
  const namesToRead = $derived(i?.folders.filter((folder) => !folder.retainedUntil && !lostHere(folder.area)).map((folder) => folder.name).join(", "));
  const owners = $derived(f && current?.audit?.folders[f.id]?.owners);
  const required = $derived(
    direct || asksPassword || goBack
      ? undefined
      : resumingErase
        ? p!.job!.name
        : kind === "import"
          ? found?.name
        : kind === "add"
          ? disk?.disk.serial
          : sourceMember
            ? sourceMember.disk.serial
            : kind === "share" || kind === "snapshot"
              ? undefined
              : f
                ? f.name
                : [
                      "adjudicate",
                      "finish-provision",
                      "discard-provision",
                      "abandon-provision",
                      "finish-import",
                    ].includes(kind) && p
                  ? nameOf(p)
                  : undefined,
  );
  const discard = kind === "discard-fast" ? (repair?.unreadable ? "Remove the unreadable part" : repair?.empty ? "Finish the repair" : "Discard Fast data") : kind === "discard-provision" ? "Erase incomplete pool" : "";
  const single = ["replace", "rejoin"].includes(kind) && repair?.single;
  const damaged =
    (kind === "replace" && repair?.mayBeDamaged) || (kind === "adjudicate" && !goBack && d?.waiting?.for === "cutOff");
  const fast = $derived(
    preset === "fast" || ((kind === "move" || kind === "folder") && i?.areas.find((a) => a.id === area)?.preset === "fast"),
  );
  /** The names that a new folder uses too: without a second disk, Fast is just one copy. */
  const level = (key: SmartPreset) =>
    key === "fast" && selected.length < 2
      ? { name: t("folder-level-unsafe"), disks: 1, help: t("folder-warn-lost") }
      : { name: t(`folder-level-${key}`), disks: key === "fast" ? 2 : minimum[key], help: t(`smart-${key}-help`) };
  const capacity = ["grow", "area", "create"].includes(kind);
  const topology = ["replace", "remove", "rejoin"].includes(kind);
  const needsName = ["create", "folder", "restore", "retained"].includes(kind);
  const dangerous =
    resumingErase ||
    [
      "create",
      "destroy",
      "add",
      "remove",
      "replace",
      "rejoin",
      "discard-provision",
      "discard-fast",
      "delete",
      "purge",
      "accept",
      "adjudicate",
      "abandon-provision",
    ].includes(kind) ||
    p?.recordState === "destroyed";
  const unchanged = $derived(
    original === stamp &&
      originalPool === standing(current) &&
      originalUsers === JSON.stringify(accounts) &&
      (!p || recover || (f ? folderWritable(p, kind, f.area) : changeable(p, kind)) || (kind === "add" && takesDisk(p)) || (kind === "destroy" && destroyable(p))),
  );
  const available = $derived(enabled && unchanged);
  let estimates = $state<Record<string, string>>({});
  let free = $state<Record<string, number>>({});
  const startingLimit = $derived.by(() => {
    if (kind !== "create" && kind !== "area") return null;
    const sizes = selected.map((id) => kind === "area"
      ? free[id] ?? 0
      : empty.find((entry) => entry.disk.id === id)?.disk.sizeBytes ?? 0);
    return startingGiB(preset, sizes, kind === "create");
  });
  let size = $derived(startingLimit === null ? "100" : startingLimit ? String(startingLimit) : "");
  const sizeError = $derived.by(() => {
    if (!capacity) return "";
    if (!size && startingLimit === 0) return preset ? t("folder-size-none") : "";
    if (!/^[1-9]\d*$/.test(size)) return t("folder-size-whole");
    if (kind === "grow") {
      const legs = i?.bindings.find((b) => b.fs_uuid === area)?.legs;
      if (legs?.length && legs.every((id) => free[id] != null)) {
        // Each disk must also fit the growth reserve before rounding up.
        const max = Math.min(...legs.map((id) => Math.floor(free[id] / 2 ** 30 - 0.5)));
        if (max < 1) return t("folder-size-none");
        if (Number(size) > max) return t("folder-size-max", { max });
      }
    }
    const max = Math.floor(Number.MAX_SAFE_INTEGER / 2 ** 30);
    return Number(size) > max ? t("folder-size-max", { max }) : "";
  });
  const slices = $derived(protectedSlices([...(i?.members ?? []).filter(m => kind !== "replace" || m.records_guid !== source).map(m => m.disk.sizeBytes),
       ...(kind === "add" && disk ? [disk.disk.sizeBytes] : [])]));
  function disksFor(id: string) {
    const legs = i?.bindings.find(b => b.fs_uuid === id)?.legs;
    return i?.members.filter(m => legs?.includes(m.records_guid)).map(m => m.disk.serial || m.disk.id).join(", ");
  }
  $effect(() => {
    if (!p || !["folder", "area", "grow", "add", "expand"].includes(kind) || !available) return;
    let active = true;
    void api
      .smartForecast("space", { pool: p.pool })
      .then((raw) => {
        const result = raw as {
          revision: Revision;
          newDiskGrowth: typeof newDiskGrowth;
          parityDisks: { max: number; used: number };
          available: Record<string, number>; presets: { estimates: Record<string, number | null> }[];
        };
        if (!active || !same(result.revision, p.revision)) return;
        free = result.available ?? {};
        newDiskGrowth = result.newDiskGrowth;
        parityDisks = result.parityDisks;
        for (const row of result.presets)
          for (const [id, value] of Object.entries(row.estimates ?? {}))
            if (value != null && Number.isSafeInteger(value)) estimates[id] = bytes(value);
      })
      .catch(() => {});
    return () => {
      active = false;
    };
  });
  const request = $derived.by((): Request | undefined => {
    if (
      !available ||
      invalid ||
      (required !== undefined && (!required || required !== typed)) ||
      (!asksPassword && discard !== phrase) ||
      ((fast || single || damaged) && !risk) ||
      (needsName && !validName.test(name))
    )
      return;
    const pool = p?.pool,
      folder = f?.id,
      confirm = asksPassword ? (f?.name ?? nameOf(p!)) : goBack ? d?.review?.confirm : typed;
    if (capacity && !size) return undefined;
    const amount = Number(size) * 2 ** 30;
    if (sizeError) return;
    const make = (key: string, params: Record<string, unknown>) => ({ operation: "smart-" + key, params });
    switch (kind) {
      case "create":
        return preset &&
          selected.length >= minimum[preset] &&
          selected.length <= 32 &&
          selected.every((id) => empty.some((x) => x.disk.id === id))
          ? make("pool-create", { name, disks: selected, preset, bytes: amount })
          : undefined;
      case "area":
        return preset && selected.length >= minimum[preset]
          ? make("pool-area-create", { pool, preset, bytes: amount, members: selected }) : undefined;
      case "folder":
        return area ? make("folder-create", { pool, area, name }) : undefined;
      case "add":
        return disk?.disk.serial
          ? make("pool-disk-add", {
              pool,
              disk: disk.disk.id,
              confirm,
              autoGrow: !poolDegradedOrRecovering && addChoice === "autogrow",
              keepAsSpare: poolDegradedOrRecovering || addChoice === "spare",
              ...(!poolDegradedOrRecovering && addChoice === "attach" && attachableFolder ? { growFolder: attachableFolder.folder.id } : {}),
            })
          : undefined;
      case "expand":
        return make("parity-expand", { pool });
      case "grow":
        return area ? make("pool-grow", { pool, area, bytes: amount }) : undefined;
      case "replace":
      case "remove":
      case "rejoin":
        return sourceMember?.disk.serial &&
          !sourceReason(source) &&
          (kind === "remove" || spare.some((m) => m.records_guid === target))
          ? make("pool-disk-" + kind, {
              pool,
              member: source,
              confirm,
              ...(kind === "remove" ? {} : { target }),
              ...(single ? { acceptSingleSurvivor: true } : {}),
              ...(damaged ? { acceptDamage: true } : {}),
            })
          : undefined;
      case "destroy":
        return make("pool-destroy", { pool, confirm });
      case "adjudicate":
        return p && ready(p) ? make("pool-adjudicate", { pool, confirm, keep: d!.verified, ...(damaged ? { acceptDamage: true } : {}) }) : undefined;
      case "discard-fast":
        return make("fast-discard", { pool, area: repair?.area, discard, confirm });
      case "resume":
      case "cancel":
        return p?.job
          ? make("pool-job-control", { pool, job: p.job.id, action: kind, ...(resumingErase ? { confirm } : {}) })
          : undefined;
      case "finish-provision":
      case "discard-provision":
      case "abandon-provision":
      case "finish-import":
        return make("pool-job-control", { pool, confirm, action: kind, ...(discard ? { discard } : {}) });
      case "import":
        return found ? make("pool-import", { revision: found.revision, confirm, ...(restoreShares && found.restore?.folders.length ? { restoreShares: found.restore.digest, restoredAccess: found.restore } : {}), ...(found.recovery ? { recovery: found.recovery } : {}) }) : undefined;
      case "schedule":
        return /^\d+$/.test(days) && Number(days) <= 365 ? make("pool-schedule-set", { pool, days: Number(days) }) : undefined;
      case "scrub":
      case "audit":
        return make("pool-" + kind, { pool });
      case "share":
        return make("folder-share", {
          pool,
          folder,
          users,
          expectedGrants: f?.grants ?? [],
          ...(retained.length ? { keepGrants: retained } : {}),
          previousVersions,
          ...(editors.length ? { editors } : {}),
          ...(replaceFor === people ? { replaceAccess: true } : {}),
        });
      case "owners":
        return users.length === 1 && from && owners?.[from] && (f?.recordedGrants ?? f?.grants?.length) === 0
          ? make("pool-reassign-owners", { pool, folder, confirm, users, fromUid: Number(from) })
          : undefined;
      case "move":
        return area ? make("folder-preset-set", { pool, folder, confirm, target: area }) : undefined;
      case "snapshot":
      case "delete":
      case "purge":
      case "restore":
      case "accept":
      case "retained": {
        const suffix = {
          snapshot: "snapshot",
          delete: "delete",
          purge: "purge-deleted",
          restore: "restore-deleted",
          accept: "accept-conversion",
          retained: "restore-retained",
        }[kind];
        return make("folder-" + suffix, { pool, folder, confirm: kind === "snapshot" ? f?.name : confirm, ...(needsName ? { name } : {}) });
      }
    }
  });
  const button = $derived(
    kind === "import" && found?.recovery?.missing.length ? t(found.recovery.missing.length === 1 ? "smart-found-without" : "smart-found-without-many") :
    kind === "create"
      ? "Erase " + selected.length + (selected.length === 1 ? " disk" : " disks") + " and create pool"
      : kind === "add"
        ? "Erase and add disk"
        : kind === "expand"
          ? t("smart-expand")
          : goBack
            ? t("smart-go-back")
            : actionLabel(kind, p, t),
  );
  $effect(() => {
    if (!open && !busy) close();
  });
  $effect(() => {
    if (!unchanged && !submitted) {
      invalid = true;
      agree = false;
      risk = false;
      void tick().then(resetFocus);
    }
  });
  let writersBlocked = $state(false);
  async function lookup() {
    if (!p || busy || invalid || !available || !writable(p)) return;
    busy = true;
    error = "";
    from = "";
    try {
      const req = { operation: "smart-pool-audit", params: { pool: p.pool } };
      const op = await api.plan(req.operation, req.params);
      ensure(available && !invalid && !op.needsPassword);
      review(op, req, p, disks, accounts);
      const result = await runPlanned(op);
      if (result.state !== "completed") error = describeOperationError(result.error, result.result);
      if (!(await refresh(true))) error ||= t("error-storage-state-unavailable");
    } catch (e) {
      error = describe(e);
    } finally {
      busy = false;
    }
  }

  let waitingForDisk = $state(false);
  $effect(() => {
    if (kind !== "replace" || !busy || submitted) return;
    const timer = setTimeout(() => (waitingForDisk = true), 2000);
    return () => {
      clearTimeout(timer);
      waitingForDisk = false;
    };
  });

  let disposed = false;
  onDestroy(() => { disposed = true; });
  const reviewLimit = 5 * 60_000;

  async function withinReview<T>(work: Promise<T>, end: number): Promise<T> {
    if (kind !== "replace") return work;
    let timer: ReturnType<typeof setTimeout> | undefined;
    const timeout = new Promise<never>((_, reject) => {
      timer = setTimeout(() => reject(new ApiFailure(409, "storage-state-unavailable", "")), Math.max(0, end - performance.now()));
    });
    try {
      return await Promise.race([work, timeout]);
    } finally {
      clearTimeout(timer);
    }
  }

  async function checkDisks(end: number) {
    while (open && !disposed && (kind !== "replace" || performance.now() < end)) {
      // Folder changes review the current pool and grants. They do not
      // select a disk, so leave the full disk inventory to its usual refresh.
      const checked = await withinReview(refresh(!["folder", "share", "delete"].includes(kind)), end);
      await tick();
      if (disposed) return false;
      if (checked || kind !== "replace" || !storageBusy || !unchanged || invalid) return checked;
      await new Promise((resolve) => setTimeout(resolve, Math.min(2000, end - performance.now())));
    }
    return false;
  }

  async function plan() {
    if (!request || busy) return;
    const req = request;
    busy = true;
    error = "";
    writersBlocked = false;
    mismatch = "";
    try {
      const end = performance.now() + reviewLimit;
      const op = await withinReview(api.plan(req.operation, req.params), end);
      if (kind === "replace" && storageBusy && unchanged && !invalid && !(await checkDisks(end))) {
        error = t("error-storage-state-unavailable");
        return;
      }
      ensure(available && !invalid && same(req, request));
      const summary = review(op, req, p, disks, accounts);
      if (direct && !op.needsPassword && !(op.plan as { vmPoolWarning?: string }).vmPoolWarning) {
        ensure(await refresh(true));
        await tick();
        ensure(available && !invalid && same(req, request));
        remember(op.id, null);
        submitted = true;
        close();
        try {
          await api.submit(op.id, op.planSha256);
        } catch (e) {
          if (e instanceof ApiFailure && e.status >= 400 && e.status < 500) {
            forget(op.id);
            showToast("error", describe(e));
          }
        }
        await refresh(true);
        return;
      }
      planned = { op, req, summary };
      agree = false;
    } catch (e) {
      const msg = describe(e);
      if (users.length && e instanceof ApiFailure && e.code === "smart-folder-people") mismatch = people;
      const workloads = msg.includes("App or VM storage is currently writable"),
        editing = /someone can edit files/i.test(msg);
      if (workloads || editing) {
        writersBlocked = workloads;
        error = t(workloads && editing ? "smart-writers-both" : workloads ? "smart-writers-workloads" : "smart-writers-editors");
      } else if (e instanceof ApiFailure && e.code === "smart-expand-no-room") {
        error = t("smart-expand-no-room");
      } else if (e instanceof ApiFailure && e.code === "smart-parity-full" && kind === "expand" && parityDisks) {
        error = `${t("smart-expand-full")} ${t("smart-parity-disks", { ...parityDisks, needed: 2 })}`;
      } else {
        error = msg;
      }
    } finally {
      busy = false;
      await tick();
      resetFocus();
      const notice = capacity && error ? stack?.querySelector('[role="alert"]') : changeFiles;
      notice?.scrollIntoView({ block: "nearest" });
    }
  }
  let acceptedFor = $state("");
  const warning = $derived((planned?.op.plan as {vmPoolWarning?: string} | undefined)?.vmPoolWarning);
  const agreed = $derived((!needsDiskKey || !!diskKey.trim()) && (!warning || acceptedFor === planned?.op.id) && (planned?.op.needsPassword ? !!password : agree));
  async function run() {
    if (!planned || !agreed || busy || invalid || submitted || !available) return;
    busy = true;
    error = "";
    const { op, req } = planned;
    try {
      const checked = await checkDisks(performance.now() + reviewLimit);
      if (!checked && unchanged) {
        error = t("error-storage-state-unavailable");
        return;
      }
      ensure(available && !invalid && request && same(req, request));
      review(op, req, p, disks, accounts);
      if (needsDiskKey && p) {
        if (!diskKey.trim()) return;
        try {
          await api.unlockSmartPool(p.pool, diskKey.trim());
        } catch (e) {
          error = describe(e);
          return;
        } finally {
          diskKey = "";
        }
        ensure(available && !invalid && request && same(req, request));
      }
      remember(op.id, preset);
      let refused: unknown;
      const reply = api.submit(op.id, op.planSha256, password || undefined, warning || undefined).catch((e) => (refused = e));
      if (op.needsPassword) {
        await reply;
        if (refused instanceof ApiFailure && (refused.status === 403 || refused.status === 429)) {
          forget(op.id);
          error = describe(refused);
          password = "";
          return;
        }
      }
      const grows = kind === "add" && (req.params.autoGrow || req.params.growFolder);
      const extended = attachableFolder?.folder.name ?? "";
      submitted = true;
      close();
      // Only the original operation can resolve an interrupted reply.
      await reply;
      await refresh(true);
      if (grows && !refused) {
        const added = (await finished(op).catch(() => undefined))?.result as { notGrown?: string; folderNotGrown?: string } | null | undefined;
        if (added?.notGrown === "one-disk") showToast("info", t("smart-add-waits"), undefined, 0);
        if (added?.notGrown === "smart-parity-full" && parityDisks) showToast("info", t("smart-add-full"), t("smart-parity-disks", { ...parityDisks, needed: 2 }), 0);
        if (added?.folderNotGrown)
          showToast("error", t("smart-grow-folder-failed", { folder: extended }), describeOperationError(added.folderNotGrown) + " " + t("smart-grow-folder-retry"), 0);
        await refresh(true);
      }
    } catch (e) {
      if (e instanceof ApiFailure && e.code === "storage-state-unavailable") {
        error = t("error-storage-state-unavailable");
        return;
      }
      invalid = true;
      agree = false;
    } finally {
      busy = false;
      if (invalid) {
        await tick();
        resetFocus();
      }
    }
  }
</script>

{#snippet restored(access: NonNullable<FoundPool["restore"]>)}
  {#each restoreShares ? access.folders : [] as folder}
    <p><strong>{folder.identity.name}</strong>{folder.share !== folder.identity.name ? " (" + folder.share + ")" : ""} ·
      {folder.people.map((person) => person.name + " (" + t(person.edit ? "smart-restore-edit" : "share-read-only") + ")").join(", ")}<br />
      {t("share-previous-versions")} · {t(folder.previousVersions ? "devices-sys-on" : "devices-sys-off")}</p>
  {/each}
  {#if access.skipped.length}<p class="warning">{access.name} · {t("smart-restore-closed", { names: access.skipped.join(", ") })}</p>{/if}
  {#if access.omitted.length}<p class="warning">{t("smart-restore-omitted", { names: access.omitted.join(", ") })}</p>{/if}
{/snippet}

<Dialog bind:open wide dismissible={!busy} title={planned && kind !== "adjudicate" ? "Review · " + title : title}>
  <div class="stack" bind:this={stack} class:creating={kind === "create"}>
    {#if invalid}<p class="danger" role="alert" id={alertId}>
        The pool, accounts or disks changed. Close this window and review the current choices.
      </p>{:else if !enabled && !submitted && !waitingForDisk}<p class="warning" role="status">{t("error-storage-state-unavailable")}</p>{/if}
    {#if kind === "destroy" && p && !recover && (!writable(p) || i?.paritySetStatus?.some((x) => x.state === "frozen" || x.state === "dirtyDegraded"))}<p class="warning">{t("smart-destroy-damaged")}</p>{/if}
    {#if recover && p && (!reconnected || keepsReturned(p))}<p class="warning">{p.recovery.reason} {p.recovery.prerequisite} {p.recovery.effect}</p>{/if}
    {#if kind === "adjudicate" && d?.review && !goBack && !copies}
      <strong>{button + "?"}</strong>
      {#each d.expected as row}
        <div class="line">
          <strong>{d.verified.includes(row.expected.records_guid) ? "Keep" : "Leave out"} · {row.state === "current" ? "Disk record matches" : row.state === "prepared" ? "Ready" : row.state === "returned" ? "Reconnected" : row.state === "stale" ? "Older disk record" : row.state === "missing" ? "Missing" : "Needs checking"}</strong>
          <span>
            {[driveName(row.expected.disk, t), bytes(row.expected.disk.sizeBytes), row.expected.disk.serial, distinctId(row.expected.disk)].filter(Boolean).join(" · ")}
          </span>
        </div>
      {/each}
      {#each d.retired as m}<p>Already left out · {[driveName(m.disk, t), m.disk.serial, distinctId(m.disk)].filter(Boolean).join(" · ")}</p>{/each}
      {#if reconnected && !keepsReturned(p)}
        <p>{t("smart-reconnected-hint")}</p>
      {:else if !reconnected}
        {#if p && !keepsReturned(p) && d.waiting?.for !== "onlyCopy"}<p>{t(d.review.requiresOffline ? "smart-left-out" : "smart-left-out-live")}</p>{/if}
        {#if closedAfter.length}<p class="warning">{t("smart-stays-read-only", { folders: closedAfter.join(", ") })}</p>{/if}
      {/if}
      {#each (d.folders ?? []).filter((f) => f.olderCopy) as f (f.id)}
        <p class="warning">{t(!f.olderCopy?.side ? "smart-older-decision-returned" : f.olderCopy.certain ? "smart-older-decision" : "smart-older-decision-maybe", {
          folder: f.name,
          disks: diskNames(d.expected.map((row) => row.expected).filter((m) => f.olderCopy?.newer.includes(m.records_guid))),
        })}</p>
      {/each}
      {#each reconnected ? [] : (d.folders ?? []).filter((f) => f.moving) as f (f.id)}
        <p class="warning">{t(f.moving?.survives ? "smart-move-decision-kept" : "smart-move-decision-lost", {
          folder: f.name,
          disks: diskNames(d.expected.map((row) => row.expected).filter((m) => f.moving?.lost.includes(m.records_guid))),
        })}</p>
      {/each}
      <p>{d.affected?.length ? "Folders affected · " + d.affected.join(", ") : d.affected ? "The server found no affected folders." : "The server could not tell which folders are affected."}</p>
    {/if}
    {#if kind === "discard-fast" && repair?.empty}<p>Access may pause during this change.</p>
      {#if repair.unreadable}<p class="warning">{t("smart-unreadable-confirm")}</p>{/if}
    {:else if kind === "discard-fast"}<p class="danger">
        Try read-only rescue at the server console first. Copy recoverable files elsewhere before permanently discarding these
        folders.
      </p>{/if}
    {#if !planned}
      {#if needsName}<TextField
          label={kind === "create" ? "Pool name" : "Folder name"}
          bind:value={name}
          hint={t("name-hint")}
        />{/if}
      {#if kind === "expand"}<p>{t("smart-expand-help")}</p>{/if}
      {#if kind === "add" && lostOnly}<p>{t("smart-add-beside-lost")}</p>{/if}
      {#if kind === "create" || kind === "add"}
        <fieldset>
          <legend>{kind === "create" ? "Choose disks" : "Choose a new disk"}</legend>
          {#each empty as entry (entry.disk.id)}
            <label class="choice choice-card">
              {#if kind === "create"}<input
                  type="checkbox"
                  checked={selected.includes(entry.disk.id)}
                  disabled={selected.length >= 32 && !selected.includes(entry.disk.id)}
                  onchange={(e) => {
                    selected = e.currentTarget.checked
                      ? [...selected, entry.disk.id]
                      : selected.filter((id) => id !== entry.disk.id);
                    risk = false;
                    if (preset && selected.length < minimum[preset]) preset = null;
                    if (!preset && selected.length >= 2) preset = "safe";
                  }}
                />
              {:else}<input
                  type="radio"
                  name="new"
                  disabled={!entry.disk.serial}
                  checked={selected.includes(entry.disk.id)}
                  onchange={() => {
                    selected = [entry.disk.id];
                    typed = "";
                  }}
                />{/if}
              <span>
                <strong>
                  {[
                    driveName(entry.disk, t),
                    bytes(entry.disk.sizeBytes),
                    t(entry.disk.rotational ? "disk-kind-hdd" : "disk-kind-ssd"),
                    transportName(entry.disk.transport),
                  ].filter(Boolean).join(" · ")}
                </strong>{[
                  entry.disk.serial || (kind === "add" ? "Serial required to add this disk" : "No serial"),
                  distinctId(entry.disk),
                ].filter(Boolean).join(" · ")}
                {#if kind === "add" && entry.disk.id === returned}<span class="danger">{t("smart-old-disk")}{entry.disk.id === stoppedDisk ? ` ${t("smart-old-disk-risk")}` : ""}</span>{/if}
              </span>
            </label>
          {:else}<p>No eligible empty disks. Check disk ownership and contents on Disks.</p>{/each}
        </fieldset>
        <p>
          Selected physical capacity · {bytes(
            empty.filter((x) => selected.includes(x.disk.id)).reduce((n, x) => n + x.disk.sizeBytes, 0),
          )}. System, busy and unidentified disks are excluded. Review disks with existing data separately in Disks.
        </p>
        {#if kind === "add" && disk}
          {#if poolDegradedOrRecovering}
            <p class="warning">
              This pool has a degraded or missing disk or pending recovery. Auto-growing folders is blocked — add this disk as a spare and use Replace instead.
            </p>
          {:else if growth === "grows" || attachableFolder}
            <fieldset>
              <legend>What should happen with this disk?</legend>
              {#if growth === "grows"}
                <label class="choice choice-card">
                  <input type="radio" name="addChoice" value="autogrow" bind:group={addChoice} />
                  <span><strong>Grow Protected folders automatically</strong>{t("smart-add-protected")}</span>
                </label>
              {/if}
              {#if attachableFolder}
                <label class="choice choice-card">
                  <input type="radio" name="addChoice" value="attach" bind:group={addChoice} />
                  <span><strong>Grow {attachableFolder.folder.name} onto the new disk</strong>{t("smart-add-grow", { folder: attachableFolder.folder.name })}</span>
                </label>
              {/if}
              <label class="choice choice-card">
                <input type="radio" name="addChoice" value="spare" bind:group={addChoice} />
                <span><strong>Keep as spare</strong>Reserve this disk for replacing a failed drive without allocating it yet.</span>
              </label>
            </fieldset>
          {/if}
          {#if !poolDegradedOrRecovering && growth === "waits"}<p>{t("smart-add-waits")}</p>{/if}
          {#if !poolDegradedOrRecovering && sharing}<p>{t("smart-add-shared", { folders: sharing })}</p>{/if}
          {#if !poolDegradedOrRecovering && growth === "full" && parityDisks}<p>{t("smart-add-full")} {t("smart-parity-disks", { ...parityDisks, needed: 2 })}</p>{/if}
        {/if}
      {/if}
      {#if ((kind === "add" && disk) || (kind === "replace" && source && target)) && slices.tiers.length}
        <p>Layout limits before reserves, overhead and existing allocations · Up to {bytes(slices.paired)} with two copies or {bytes(slices.parity)} with single parity and mirrored pairs.</p>
        {#each slices.tiers as tier}<p>{tier.width} disks × {bytes(tier.depth)} each</p>{/each}
        {#if slices.unusedByParity}
          <p>Each parity set uses equal whole GiB per disk, up to 16 TiB each. Rounding and the size limit leave {bytes(slices.unusedByParity)} of raw space outside the parity sets.</p>
        {/if}
        {#if slices.unmatched}<p class="warning">{bytes(slices.unmatched)} has no partner at this depth. Add another disk to protect this space.</p>{/if}
        <p>New distributed parity folders use matching free space by default. If two larger disks have space left, create a Safe folder without parity to mirror it.</p>
      {/if}
      {#if kind === "area" && i}
        <fieldset><legend>Disks for this area</legend>
          {#each i.members as m}
            <label class="choice choice-card"><input type="checkbox" value={m.records_guid} bind:group={selected} />
              {m.disk.serial || m.disk.id} · {free[m.records_guid] == null ? "Free space unknown" : bytes(free[m.records_guid]) + " available after reserves"}
            </label>
          {/each}
        </fieldset>
        <p>Choose the larger disks to mirror their remaining space. To use the same disks and protection, grow the existing area.</p>
      {/if}
      {#if kind === "create" || kind === "area"}
        <fieldset>
          <legend>Protection for these folders</legend>
          {#each presets.filter((k) => k !== "fast" || !i?.areas.some((a) => a.preset === k)) as key}
            <label class="choice choice-card">
              <input
                type="radio"
                name="preset"
                value={key}
                bind:group={preset}
                disabled={selected.length < minimum[key]}
                onchange={() => (risk = false)}
              />
              <span>
                <strong>{level(key).name} · {level(key).disks} {level(key).disks === 1 ? "disk" : "disks"} minimum</strong>{level(key).help}
              </span>
            </label>
          {/each}
        </fieldset>
        <p>Copies don’t protect against accidental deletion. Keep a separate backup.</p>
      {/if}
      {#if ["grow", "folder", "move"].includes(kind)}
        <fieldset>
          <legend>{kind === "move" ? "Move to" : "Protection level"}</legend>
          {#each i?.areas.filter((a) => a.id !== f?.area && !lostHere(a.id)) ?? [] as a}
            <label class="choice choice-card">
              <input type="radio" name="level" value={a.id} bind:group={area} onchange={() => (risk = false)} /><span>
                <strong>{t("smart-" + a.preset)} · {disksFor(a.id)}</strong>{t("smart-" + a.preset + "-help")}
                {#if kind === "folder"}<span>
                    Estimated space shared by these folders · {estimates[a.id] ?? "Unknown"}
                  </span>{/if}
              </span>
            </label>
          {:else}<p>First set up another level under Change pool.</p>{/each}
        </fieldset>
      {/if}
      {#if kind === "folder" && i}
        <Button disabled={!available || invalid || busy} onclick={() => setup(name)}>Set up another protection level</Button>
      {/if}
      {#if capacity}
        <TextField
          label={kind === "grow"
            ? "Additional space requested (GiB)"
            : "How much space should these folders share to start? (GiB)"}
          bind:value={size}
          error={sizeError}
        />
        <p>Excludes extra space for copies and filesystem overhead. Actual file capacity isn’t guaranteed.</p>
      {/if}
      {#if kind === "import"}
        <SmartFound only={p?.pool} bind:chosen={found} />
        {#if found?.restore}
          {#if found.restore.folders.length}
            <label><input type="checkbox" bind:checked={restoreShares} /> {t("smart-restore-share")}</label>
          {/if}
          {@render restored(found.restore)}
        {/if}
      {/if}
      {#if direct && namesToRead}<p>{t(kind === "audit" ? "owner-read" : "check-read", { folders: namesToRead })}</p>{/if}
      {#if kind === "audit"}<p>{t("owner-help")}</p>{/if}
      {#if kind === "scrub"}<p>{t("check-time")}</p>{/if}
      {#if kind === "schedule"}<p>{t("smart-check-covers")}</p>{/if}
      {#if kind === "schedule"}<TextField
          label="Check every (days)"
          bind:value={days}
          hint="Use 1–365 days, or 0 to turn scheduled checks off."
        />{/if}
      {#if topology}
        <fieldset>
          <legend>Source disk</legend>
          {#each sources as m}
            <label class="choice choice-card">
              <input
                type="radio"
                bind:group={source}
                value={m.records_guid}
                disabled={!m.disk.serial || recover || !!sourceReason(m.records_guid)}
                onchange={() => {
                  target = "";
                  typed = "";
                }}
              /><span>
                {driveName(m.disk, t)} · {bytes(m.disk.sizeBytes)} · {m.disk.serial || "Serial required for replacement"}{distinctId(m.disk) ? " · " + distinctId(m.disk) : ""}
                {sourceReason(m.records_guid)}
              </span>
            </label>
          {/each}
        </fieldset>
        {#if kind !== "remove"}
          <fieldset>
            <legend>Replacement spare</legend>
            {#each spare as m}<label class="choice choice-card">
                <input type="radio" bind:group={target} value={m.records_guid} />{[driveName(m.disk, t), bytes(m.disk.sizeBytes), m.disk.serial, distinctId(m.disk)].filter(Boolean).join(" · ")}
              </label>
            {:else}<p>Add an unused disk first. A spare does not grow the level.</p>{/each}
          </fieldset>
          {#if stays}<p>{t("smart-swap-stays")}</p>{/if}
        {/if}
      {/if}
      {#if kind === "share" || kind === "owners"}
        {#if kind === "share"}
          {#if had.length}<ShareAgain absent={earlier.absent} />{/if}
          {#each unknown as grant}
            <label class="choice choice-card"><input type="checkbox" bind:group={retained} value={grant.accountUid} />
              {t("share-unknown-account")} · {grant.nameAtGrant} · {grant.edit ? "Can edit" : "Read only"}
            </label>
          {/each}
        {/if}
        {#if kind === "owners"}
          {#if f?.recordedGrants ?? f?.grants?.length}<p>Remove sharing before reassigning ownership.</p>{/if}
          <fieldset>
            <legend>Previous owner</legend>
            {#each Object.keys(owners ?? {}).filter((x) => Number(x) >= 1000 && Number(x) < 4294967295) as uid}<label>
                <input type="radio" bind:group={from} value={uid} />UID {uid}
              </label>
            {:else}
              <p>{owners ? t("owner-none") : t("owner-read", { folders: namesToRead ?? nameOf(p!) })}</p>
            {/each}
            <Button disabled={busy || invalid || !available || !p || !writable(p)} onclick={lookup}>{t("owner-lookup")}</Button>
          </fieldset>
        {/if}
        <fieldset>
          <legend>{kind === "share" ? "Accounts with access" : "New owner"}</legend>
          {#each accounts.filter((a) => a.sharePassword) as user}
            <label class="choice choice-card">
              {#if kind === "owners"}<input type="radio" name="owner" onchange={() => (users = [user.name])} />{:else}<input
                  type="checkbox"
                  value={user.name}
                  disabled={kept.some(g => g.nameAtGrant === user.name)}
                  bind:group={users}
                />{/if}{user.name}
            </label>
          {:else}<p>No accounts with a share password.</p>{/each}
          {#if accounts.some((a) => !a.sharePassword)}
            {@const missing = accounts.filter((a) => !a.sharePassword).map((a) => a.name)}
            <p class="muted">
              {missing.join(", ")} {missing.length === 1 ? "is" : "are"} not listed because {missing.length === 1 ? "it has" : "they have"} no share password yet. Set one in Users to grant share access.
            </p>
          {/if}
          {#if kind === "share"}<p class="muted">{t("groups-smart-note")}</p>{/if}
        </fieldset>
        {#if kind === "share"}
          <label class="choice choice-card"><input type="checkbox" bind:checked={previousVersions} />{t("share-previous-versions")}</label>
          <p class="muted">{t("share-previous-help")}</p>
        {/if}
        {#if kind === "share" && f?.canEdit}
          <fieldset>
            <legend>Allow editing</legend>
            {#if !f?.editors?.length && f?.editingHold}
              <p>{holdMessage(f, i, t, p)}</p>
            {/if}
            <p>Everyone else with access can only read and copy files.</p>
            {#each users as name}
              <label class="choice choice-card"><input type="checkbox" value={name} bind:group={selectedEditors} />{name}</label>
            {/each}
          </fieldset>
        {:else if kind === "share" && f?.editors?.length}
          <p>Editing permissions stay in place. If the server cannot keep them, try again after verification.</p>
        {/if}
      {/if}
      {#if (fast || single) && !damaged}<label class="warning">
          <input type="checkbox" data-need={risk ? undefined : t("form-tick")} bind:checked={risk} />{single
            ? "Only one copy remains. I understand that losing it during rebuilding could lose these files."
            : preset === "fast" && selected.length < 2
              ? t("folder-ack")
              : "I understand that a single disk failure can lose every Fast folder."}
        </label>{/if}
      {#if damaged}<label class="warning"><input type="checkbox" data-need={risk ? undefined : t("form-tick")} bind:checked={risk} />{t("smart-repair-accept-damage")}</label>{/if}
      {#if required !== undefined}<TextField
          label={"Type " + required + " to confirm" + (topology ? " the source disk" : "")}
          bind:value={typed}
          autocomplete="off"
        />{/if}
      {#if discard && !asksPassword}<TextField label={"Type “" + discard + "”"} bind:value={phrase} autocomplete="off" />{/if}
    {:else}
      {@const both = (planned.op.plan as { newDisk?: { total: number; mirror: number } }).newDisk}
      {@const outage = (planned.op.plan as { outage?: { minutes: number | null; vms: string[]; room?: { names: string; free: number }[] } }).outage}
      {@const summary = planned.summary}
      {@const q = planned.req.params}
      {#each (planned.op.plan as { caches?: { folders: string[]; alone: string }[] }).caches ?? [] as cache}
        {@const folders = cache.folders.map((name) => `“${name}”`).join(", ")}
        <p class="danger">
          {#if cache.alone === "closed"}
            {t("smart-cache-left-out-closed", { folders })}
          {:else}
            {t("smart-cache-left-out", { folders })}
            {#if cache.alone !== "opens"}{t(cache.alone === "damaged" ? "smart-cache-discard-damaged" : "smart-cache-left-out-unknown")}{/if}
          {/if}
        </p>
        <p>{t("smart-cache-left-out-last")}</p>
      {/each}
      {#if p?.job && !goBack}<p>
          Interrupted change · {p.job.kind.replace(/^smart-(pool-|folder-)?/, "").replaceAll("-", " ")} · {p.job.id}
        </p>{/if}
      {#if name}<strong>{name}</strong>{/if}
      {#if preset}<p>{level(preset).name} · {level(preset).help}</p>{/if}
      {#if area && i}<p>Level · {t("smart-" + i.areas.find((a) => a.id === area)?.preset)}</p>{/if}
      {#if capacity}
        <div class="totals">
          <span>Requested <strong>{size} GiB</strong></span><span>
            Physical {kind === "grow" ? "increase" : "allocation"} <strong>{summary.total / 2 ** 30} GiB</strong>
          </span>
        </div>
        <p>
          Includes copies and overhead. Each participating disk rounds up in 16 GiB steps. Estimated available space is checked
          after allocation.
        </p>
        {#each summary.allocation as a}<p>
            {[driveName(a.disk, t), a.disk.serial, distinctId(a.disk)].filter(Boolean).join(" · ")} · {#if kind === "grow"}{a.from / 2 ** 30} → {a.to / 2 ** 30} GiB ·
            {/if}+{a.amount / 2 ** 30} GiB
          </p>{/each}
        {#if kind === "grow"}<p class="warning">Growth cannot be undone. It leaves less room for other levels.</p>{/if}
      {/if}
      {#if summary.growth}
        <p>{t("smart-expand-review", { folder: summary.growth.folders.join(", "), size: bytes(summary.growth.bytes) })}</p>
        {#each summary.growth.disks as d}<p>{driveName(d, t)} · {d.serial}</p>{/each}
        <p>{t("smart-expand-help")}</p>
      {/if}
      {#if resumingErase}<p class="danger">
          The pool is already destroyed. Finish any outstanding erasures.
        </p>
        {#each p?.job?.folders ?? [] as folder}<p>Folder · {folder[1]}</p>{/each}{/if}
      {#if summary.erase.length}
        <p class="danger"><strong>Everything on these disks will be erased.</strong> This cannot be undone.</p>
        {#each summary.erase as entry}
          <div class="line">
            <strong>{driveName(entry.disk, t)} · {bytes(entry.disk.sizeBytes)}</strong><span>
              {[entry.disk.serial || "No serial", distinctId(entry.disk)].filter(Boolean).join(" · ")}
            </span>
            {#if entry.contents}<span>
                {#if entry.contents.partitions.length + entry.contents.signatures.length}{entry.contents.partitions.length} partitions · {entry.contents.signatures.length} signatures{:else}No data found{/if}
              </span>{/if}
            {#if entry.spare && (kind !== "add" || addChoice === "spare")}<span>Will be erased and kept as a spare.</span>{/if}
          </div>
        {/each}
      {/if}
      {#if topology}
        <p>Source · {sourceMember ? [driveName(sourceMember.disk, t), sourceMember.disk.serial, distinctId(sourceMember.disk)].filter(Boolean).join(" · ") : ""}</p>
        {#each spare.filter((m) => m.records_guid === target) as m}<p>
            Replacement · {[driveName(m.disk, t), m.disk.serial, distinctId(m.disk)].filter(Boolean).join(" · ")}
          </p>{/each}
        {#if stays}<p>{t("smart-swap-stays")}</p>{:else if !i?.retired.some((m) => m.records_guid === source)}<p class="warning">
          Folders and shares below will go offline during relocation and checks. Moves may become irreversible once started. Keep
          the disk attached until removal is verified. Data may remain on the old disk.
        </p>{/if}
        {#if kind === "replace" && i && paritySetsOn(i, source).some((ps) => i?.cacheAttachments?.some((c) => c.homeId === ps.home_id))}
          <p class="warning">{t("smart-replace-cache")}</p>
        {/if}
        {#if both}<p>{t("smart-replace-both", { total: bytes(both.total), mirror: bytes(both.mirror) })}</p>{/if}
        {#if !outage && i?.bindings.some((a) => a.legs.includes(source))}<p>{t("smart-repair-shares")}</p>{/if}
        {#if kind !== "remove" && repair?.offline?.length}<p class="warning">{t("smart-repair-offline", { folders: repair.offline.join(", ") })}</p>{/if}
        {#if kind !== "remove" && repair?.mayClose?.length}<p class="warning">{t("smart-repair-may-close", { folders: repair.mayClose.join(", ") })}</p>{/if}
        {#if single}<p>Only one copy remains. Another failure during rebuilding can lose these files.</p>{/if}
      {/if}
      {#if kind === "import" && found}
        <p>{t("smart-found-review", { name: found.name ?? "" })}</p>
        {#if found.recovery?.changing}<p>{t("smart-found-changing")}</p>{/if}
        {#if found.recovery?.missing.length}
          {@const away = found.disks.filter((m) => m.state === "missing" || m.state === "retired")}
          {#each away as m}
            <strong>{t("smart-found-state-" + m.state)} · {m.model} · {m.serial}</strong>
          {/each}
          <p>{t("smart-found-open", { names: found.recovery.open.join(", ") })}</p>
          {#if found.recovery.older.length}
            <p>{t("smart-found-older", { names: found.recovery.older.join(", ") })}</p>
          {/if}
          {@const uncertain = found.recovery.closed.filter((name) => !found?.beyondRepair?.includes(name))}
          {#if found.beyondRepair?.length}
            <p>{t("smart-found-beyond", { names: found.beyondRepair.join(", ") })}</p>
          {/if}
          {#if uncertain.length}
            <p>{t("smart-found-closed", { names: uncertain.join(", ") })}</p>
          {/if}
          <p>{t("smart-found-save-time")}</p>
          {#if away.some((m) => m.state === "missing")}
            <strong>{t("smart-found-newer")}</strong>
          {/if}
          {#if away.length}
            <p>{t("smart-found-keep-away")}</p>
          {/if}
          <strong>{t("smart-found-old-server")}</strong>
        {:else}
          {#each found.disks as m}<p>{m.model} · {bytes(m.sizeBytes)} · {m.serial}</p>{/each}
        {/if}
        {#if found.left?.length}<p>{t("smart-found-left")} {found.left.map((d) => d.serial).join(", ")}</p>{/if}
        {#if found.restore}
          {#if restoreShares && found.restore.folders.length}<strong>{t("smart-restore-share")}</strong>{/if}
          {@render restored(found.restore)}
        {/if}
        <strong>{t("smart-found-after")}</strong>
        <ul>
          {#if !restoreShares || !found.restore?.folders.length}<li>{t("smart-found-after-access")}</li>{/if}
          <li>{t("smart-found-after-viewing")}</li>
          <li>{t("smart-found-after-times")}</li>
          {#if found.encrypted}<li>{t("smart-found-after-key")}</li>{/if}
        </ul>
      {/if}
      {#if kind === "schedule"}<p>{days === "0" ? "Stop scheduled checks" : "Check every " + days + " days"}</p>{/if}
      {#if kind === "move"}<p>
          From {t("smart-" + i?.areas.find((a) => a.id === f?.area)?.preset)}. Transfer requires {bytes(summary.transfer!)}. The
          old copy is kept separately for 14 days.
        </p>{/if}
      {#if kind === "owners"}<p>Reassign files from UID {from} to UID {summary.toUid}. Sharing stays off.</p>{/if}
      {#if kind === "share" || kind === "owners"}<p>
          {kind === "share" ? "Access" : "New owner"} · {accessNames.join(", ") || "Remove all access"}
          {#if kind === "share" && accessNames.length}<br />Can edit · {editors.join(", ") || "Nobody"}{/if}
        </p>
        <p>
          Removed · {f?.grants
            .filter((g) => !kept.includes(g) && (!validGrants.includes(g) || !users.includes(g.nameAtGrant)))
            .map((g) => g.nameAtGrant)
            .join(", ") || "None"}
        </p>{/if}
      {#if summary.replacement}
        {@const change = summary.replacement}
        <p class="warning">
          <strong>{t("smart-people-files", { count: change.files })}</strong><br />
          {t("smart-people-gains", { names: change.gains.join(", ") || t("smart-people-nobody") })}<br />
          {t("smart-people-loses", { names: change.loses.join(", ") || t("smart-people-nobody") })}
          {#if change.deletedAccounts}<br />{t("smart-people-deleted", { count: change.deletedAccounts })}{/if}
        </p>
        <p>{t("smart-people-closed")}</p>
        {#if f?.snapshots && previousVersions}<p>{t("smart-people-versions")}</p>{/if}
      {/if}
      {#if outage}
        <p>{t("smart-replace-close")}</p>
        {#if outage.minutes && !both}
          <p>{t("smart-replace-time", { time: outage.minutes >= 120 ? t("disk-hours-short", { count: Math.ceil(outage.minutes / 60) }) : t("uptime-minutes", { minutes: outage.minutes }) })}</p>
        {/if}
        {#if outage.room?.length}
          <p>{t("smart-replace-growth")}</p>
          {#each outage.room as home}
            <p>{home.names} · {bytes(home.free)}</p>
          {/each}
        {/if}
        {#if outage.vms.length}<p>{t("smart-replace-vms", { names: outage.vms.join(", ") })}</p>{/if}
      {/if}
      {#if summary.apps?.length && kind !== "snapshot"}<p>{t("smart-used-by-apps", { apps: summary.apps.join(", ") })}</p>{/if}
      {#if kind === "destroy" && summary.appStorage?.length}
        {@const apps = [...new Set(summary.appStorage.flatMap((home) => home.apps))].sort()}
        <p class="danger">
          {apps.length
            ? t("smart-destroy-app-storage", { names: new Intl.ListFormat(currentLocale()).format(apps) })
            : t("smart-destroy-app-storage-unnamed")}
        </p>
        {#if summary.stops?.length}
          <p class="warning">{t("smart-destroy-stops", { names: new Intl.ListFormat(currentLocale()).format(summary.stops) })}</p>
        {/if}
        {#if openApps}
          <div class="writers-links destroy-storage-link">
            <Button onclick={() => { close(); openApps(); }}>{t("smart-open-apps-storage")}</Button>
          </div>
        {/if}
      {/if}
      {#if summary.vms?.length}<p class="danger">{t("plan-removes-vms", { vms: summary.vms.join(", ") })}</p>{/if}
      {#if summary.libraryVms?.length}<p>{t("plan-removes-vm-images", { vms: summary.libraryVms.join(", ") })}</p>{/if}
      {#if summary.libraryUnknown}<p>{t("plan-vm-images-unknown")}</p>{/if}
      {#if summary.vmsUnreadable}<p class="warning">{t("plan-vms-unreadable")}</p>{/if}
      {#if kind === "snapshot"}<p>This snapshot remains in the same pool. Keep an independent backup.</p>{/if}
      {#if kind === "delete"}<p>Sharing stops. Keep the folder in Recently deleted for seven days.</p>{/if}
      {#if kind === "restore" || kind === "retained"}<p>Restore separately without sharing or overwriting another folder.</p>{/if}
      {#if kind === "accept" || kind === "purge"}<p class="danger">Permanently remove this copy. This cannot be undone.</p>{/if}
      {#if kind === "discard-fast" && !repair?.empty}<p class="danger">
          All Fast folders and snapshots listed below will be permanently lost. This cannot be undone.
        </p>{/if}
      {#if summary.mayHoldCopies}<p class="danger">{t("smart-keep-disk-erase")}</p>{/if}
      {#if kind === "add"}<p>
          {addChoice === "attach" && attachableFolder
            ? t("smart-add-grow", { folder: attachableFolder.folder.name })
            : t(addChoice === "autogrow" ? "smart-add-protected" : "smart-add-spare")}
          {#if addChoice === "spare" && !poolDegradedOrRecovering && attachableFolder}{t("smart-add-later", { folder: attachableFolder.folder.name })}{/if}
        </p>{/if}
      {#if p && i && (topology || f || kind === "destroy" || (kind === "discard-fast" && !repair?.empty))}
        <strong>Affected folders and shares</strong>
        {#each affected(p, q) as item}<p>
            {item.name} · {item.snapshots} {item.snapshots === 1 ? t("ui-smart-folder-snapshot-one") : t("ui-smart-folder-snapshots")} · {item.publication?.join(", ") ||
              (item.publication ? "Not shared" : "Sharing unknown")}
          </p>{:else}<p>No folders</p>{/each}
        {#if f}<p>Access may pause during this change.</p>{/if}
      {/if}
    {/if}
    {#if error}
      <p role="alert" class="danger">{error}</p>
      {#if mismatch && mismatch === people}
        <div class="writers-links" bind:this={changeFiles}>
          <Button
            disabled={busy}
            onclick={() => {
              replaceFor = people;
              void tick().then(plan);
            }}
          >
            {t("smart-people-change")}
          </Button>
        </div>
      {/if}
      {#if writersBlocked && (openApps || openVms)}
        <div class="writers-links">
          {#if openApps}
            <Button onclick={() => { close(); openApps(); }}>{t("smart-open-apps-storage")}</Button>
          {/if}
          {#if openVms}
            <Button onclick={() => { close(); openVms(); }}>{t("smart-open-vms-storage")}</Button>
          {/if}
        </div>
      {/if}
    {/if}
  </div>
  {#if planned && warning}
    <label class="choice choice-card approval"><input type="checkbox" checked={acceptedFor === planned.op.id} onchange={(e) => acceptedFor = e.currentTarget.checked ? planned!.op.id : ""} />{warning}</label>
  {/if}
  {#if planned && needsDiskKey}
    <TextField label={t("pool-key-or-passphrase")} type="password" autocomplete="off" bind:value={diskKey} />
  {/if}
  {#if planned?.op.needsPassword}
    <TextField label={t("server-password")} type="password" autocomplete="current-password" bind:value={password} />
  {:else if planned}
    <label class="choice choice-card approval">
      <input type="checkbox" bind:checked={agree} disabled={invalid || busy} />{goBack ? t("smart-go-back-agree") : "I checked the disks and what will happen."}
    </label>
  {:else if kind === "create"}
    <p class="hint">Review protection and initial size below the disk list.</p>
  {/if}
  {#if waitingForDisk}<p role="status">{t("step-waiting-for-replacement")}</p>{/if}
  {#snippet actions()}
    <span class="back" bind:this={back}>
      <Button
        autofocus
        disabled={busy}
        onclick={() => {
          if (planned && !invalid) {
            diskKey = "";
            planned = undefined;
            agree = false;
            password = "";
            void tick().then(resetFocus);
          } else open = false;
        }}
      >
        {planned && !invalid ? "Back" : "Cancel"}
      </Button>
    </span>
    {#if planned}<Button
        variant={dangerous ? "destructive" : "primary"}
        disabled={!agreed || invalid || busy || !available}
        onclick={run}
      >
        {button}
      </Button>
    {:else}<Button variant="primary" disabled={busy || (!request && (asksPassword || !!discard || resumingErase || required !== undefined))} invalid={!request} onclick={plan}>
        {busy ? "Checking…" : kind === "scrub" ? t("smart-action-scrub") : kind === "audit" ? t("owner-lookup") : capacity ? "Preview capacity" : "Review change"}
      </Button>{/if}
  {/snippet}
</Dialog>

<style>
  .back {
    flex: 0 0 auto;
  }
  :global(dialog):has(.stack) :global(.actions button) {
    white-space: normal;
    height: auto;
    min-height: 36px;
    overflow-wrap: anywhere;
  }
  .stack,
  fieldset,
  .line,
  .choice span {
    display: flex;
    flex-direction: column;
    gap: 8px;
    min-width: 0;
  }
  .stack {
    max-height: 62dvh;
    scrollbar-gutter: stable;
    overflow: auto;
    line-height: 1.45;
    padding: 4px 4px 16px;
    overflow-wrap: anywhere;
  }
  .stack > :global(*) {
    flex-shrink: 0;
  }
  .creating { max-height: min(62dvh, max(140px, 100dvh - 310px)); }
  .creating > :global(*) { flex-shrink: 0; }
  .approval, .hint { margin-top: 12px; }
  ul { margin: 0; padding-inline-start: 18px; }
  p {
    margin: 0;
  }
  strong,
  legend {
    color: var(--enz-text);
    font-weight: 600;
  }
  fieldset {
    margin: 0;
    padding: 0;
    border: 0;
    gap: 5px;
  }
  legend {
    padding: 0 0 6px;
  }
  label {
    display: flex;
    align-items: flex-start;
    gap: 9px;
    cursor: pointer;
  }
  input {
    accent-color: var(--enz-accent);
    margin: 3px 0;
    flex-shrink: 0;
  }
  .choice,
  .line {
    padding: 10px 12px;
    border: 1px solid var(--enz-border);
    border-radius: 10px;
  }
  .choice span,
  .line {
    gap: 2px;
  }
  .choice:has(input:disabled) {
    opacity: 0.75;
    cursor: default;
  }
  .warning,
  .danger,
  .totals {
    padding: 12px;
    border-radius: 10px;
    color: var(--enz-text);
    background: var(--enz-warning-soft);
  }
  .danger {
    background: var(--enz-danger-soft);
  }
  .totals {
    display: flex;
    flex-wrap: wrap;
    justify-content: space-between;
    gap: 10px;
    background: var(--enz-accent-soft);
  }
  .totals strong {
    display: block;
    font-size: 15px;
  }
  .destroy-storage-link :global(button) { min-height: 36px; }
  .writers-links { display: flex; flex-wrap: wrap; gap: var(--enz-space-4); }
</style>
