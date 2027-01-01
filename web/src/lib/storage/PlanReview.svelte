<script lang="ts">
  // Shows what a planned change will do, from the plan the root service
  // returned. Every operation's plan uses some of these fields.
  import { bytes, day, relativeTime } from "../format";
  import { t } from "../i18n";
  import type { DiskRole } from "../api/generated/DiskRole";
  import { roleNote } from "./roles";
  import type { AccessLevel } from "../api/generated/AccessLevel";
  import type { AppExpansion } from "../api/generated/AppExpansion";
  import type { EffectiveAccess } from "../api/generated/EffectiveAccess";
  import { sameAppVersion, shownVersion } from "../apps/apps";
  import { describeCapabilities, describeExpansion } from "../apps/permissions";
  import { Icon } from "../ui";
  import VmPlan from "../vms/VmPlan.svelte";
  import { describeAccess, levelName } from "./accessText";
  import { classifyPlanChanges } from "./planChanges";
  import { olderState } from "./older";
  import type { Replacement } from "./smart";

  type PlanDisk = { id?: string; model: string; serial: string; sizeBytes: number; filesystem?: string };
  // The serial, and the WWN or namespace id when the disk has one: two
  // namespaces of one controller can share a serial but not their WWNs.
  const identifier = (d: PlanDisk | undefined) => {
    if (!d) return "";
    const wwn = d.id?.startsWith("wwn-") ? d.id.slice(4) : "";
    return [d.serial, wwn].filter(Boolean).join(" · ");
  };
  const serials = (ids: string[]) => ids.map((id) => id.replace(/^(serial|wwn)-/, "")).join(", ");
  let { plan, datasetName = (d) => d }: { plan: Record<string, unknown>; datasetName?: (dataset: string) => string } = $props();
  const disks = $derived((plan.disks as PlanDisk[] | undefined) ?? []);
  const untouched = $derived((plan.untouchedDisks as PlanDisk[] | undefined) ?? []);
  const folderShare = $derived.by(() => {
    const params = plan.params as { folder?: string; users?: string[]; editors?: string[]; principals?: object } | undefined;
    return params?.folder && params.users && params.principals ? { users: params.users, editors: params.editors } : null;
  });
  const replacement = $derived(plan.replacement as Replacement | undefined);
  const cacheGone = $derived.by(() => {
    const params = plan.params as { homeId?: string } | undefined;
    const smart = plan.layout as { cache_attachments?: { home_id: string; cache_members: string[] }[]; members?: { records_guid: string }[] } | undefined;
    const ssds = smart?.cache_attachments?.find((c) => c.home_id === params?.homeId)?.cache_members ?? [];
    return !ssds.some((id) => smart?.members?.some((m) => m.records_guid === id));
  });
  const lostCache = $derived.by(() => {
    const params = plan.params as { homeId?: string; discard?: string } | undefined;
    if (params?.discard !== "Discard cached files") return "";
    const smart = plan.layout as {
      cache_attachments?: { home_id: string; origin_uuid: string }[];
      folders?: { area: string; name: string; retained_until?: unknown }[];
    };
    const home = smart.cache_attachments?.find((c) => c.home_id === params.homeId)?.origin_uuid;
    return (smart.folders ?? []).filter((f) => f.area === home && f.retained_until == null).map((f) => `“${f.name}”`).join(", ");
  });
  const steps = $derived((plan.stepIds as string[] | undefined) ?? []);
  type OldDisk = { model: string; serial: string; sizeBytes: number; present: boolean };
  const old = $derived(plan.old as OldDisk | undefined);
  const lastParity = $derived(plan.lastParityUpdate as { at: number | null; failed: boolean } | undefined);
  const missing = $derived(((plan.missing as { name: string }[] | undefined) ?? []).map((m) => m.name));
  const commands = $derived((plan.commands as string[][] | undefined) ?? []);
  const layout = $derived(typeof plan.layout === "string" && typeof plan.kind === "string" ? plan.layout : null);
  type AppStorage = { key: string; label: string; kind: string; access: string; share?: string | null; person?: string | null };
  const appStorage = $derived(Array.isArray(plan.storage) ? (plan.storage as AppStorage[]) : []);
  const images = $derived((plan.images as string[] | undefined) ?? []);
  const expansions = $derived((plan.expansions as AppExpansion[] | undefined) ?? []);
  const isApp = $derived(Array.isArray(plan.images));
  const allowed = $derived.by(() => {
    if (!isApp) return [];
    const out = appStorage.map((s) =>
      s.kind === "share" ? t(`plan-app-share-${s.access}`, { label: s.label, share: s.share ?? "" }) : t("plan-app-data", { label: s.label, dataset: datasetName(String(plan.dataset ?? "")) }),
    );
    for (const s of appStorage) {
      if (s.person) out.push(t("plan-app-person", { share: s.share ?? "", person: s.person }));
    }
    if (plan.gpu === true) out.push(t("permission-gpu-required"));
    if (lanPorts.length) out.push(t("permission-lan-ports", { ports: lanPorts.join(", ") }));
    out.push(...describeCapabilities(capabilities));
    if (typeof plan.hostNetwork === "string") out.push(t("permission-host-network"));
    if (typeof plan.vpnTunnel === "string") out.push(t("permission-vpn-tunnel"));
    if (plan.ai === true) out.push(t("permission-ai"));
    return out;
  });
  const lanPorts = $derived((plan.lanPorts as string[] | undefined) ?? []);
  const classifiedChanges = $derived(classifyPlanChanges(plan));
  const changes = $derived(classifiedChanges.packageChanges);
  const textChanges = $derived(classifiedChanges.textChanges);
  const stoppedApps = $derived((Array.isArray(plan.apps) && !isApp ? (plan.apps as string[]) : []));
  type Release = { sequence: number; released: string };
  const point = $derived(plan.restorePoint as { createdAt: number; before?: Release } | undefined);
  const capabilities = $derived((plan.capabilities as string[] | undefined) ?? []);
  type ShareChange = { label: string; from?: string | null; to?: string | null; person?: string | null };
  const shareChanges = $derived(!isApp && Array.isArray(plan.storage) ? (plan.storage as ShareChange[]).filter((c) => "to" in c) : []);
  const gpu = $derived(plan.gpu && typeof plan.gpu === "object" ? (plan.gpu as { from: boolean; to: boolean }) : null);
  type Dependents = { replicas?: string[]; shares: string[]; apps: { id: string; name: string }[]; stops?: { id: string; name: string }[]; vms: string[]; libraryVms: string[]; libraryUnknown: boolean; backups: string | null; datasets: string[]; snapshots: number };
  const dependents = $derived(plan.dependents as Dependents | undefined);
  const removedDisks = $derived((plan.removedDisks as PlanDisk[] | undefined) ?? []);
  const coral=$derived(plan.coral as {from:boolean;to:boolean}|undefined);
  const lan=$derived(plan.lanAddress as {from:string|null;to:string|null}|undefined);
  type ConfigDiff = { field: string; from: string; to: string };
  const configDiff = $derived(Array.isArray(plan.diff) ? (plan.diff as ConfigDiff[]) : []);
  const createShares = $derived(Array.isArray(plan.createShares) ? (plan.createShares as string[]) : []);
  // Two versions of one tag differ only in their digest; its start tells them apart.
  const shortDigest = (text: string) => text.replace(/(:[\w.-]+)?@sha256:([0-9a-f]{12})[0-9a-f]{52}/g, "$1 ($2)");
  const diffLabel = (field: string) => t(`apps-diff-${field}`);
  type GroupPlan = { name: string; id?: string | null; from?: string | null; members: string[]; added?: string[]; removed?: string[]; deleted?: boolean };
  const group = $derived(plan.group && typeof plan.group === "object" ? (plan.group as GroupPlan) : undefined);
  type AccessChange = { user: string; share: string; from: AccessLevel; to: AccessLevel };
  const accessChanges = $derived((plan.accessChanges as AccessChange[] | undefined) ?? []);
  const lostAccess = $derived(accessChanges.filter((c) => c.to === "none"));
  const otherAccess = $derived(accessChanges.filter((c) => c.to !== "none"));
  const withdraws = $derived(accessChanges.some((c) => c.to === "none" || (c.from === "write" && c.to === "read")));
  const nfsClients = $derived((plan.share as { nfs?: { clients: string[] } | null } | undefined)?.nfs?.clients ?? []);
  const configureLines = $derived([
    ...(coral && coral.from!==coral.to ? [t("apps-coral")+" · "+t(coral.to?"ops-on":"ops-off")] : []),
    ...(lan && lan.from!==lan.to ? [t("apps-macvlan-address")+" · "+(lan.from??"–")+" → "+(lan.to??"–")] : []),
    ...shareChanges.map((c) => t("plan-app-share-change", { label: c.label, from: c.from ?? "–", to: c.to ?? "–" })),
    ...shareChanges.filter((c) => c.person).map((c) => t("plan-app-person", { share: c.to ?? "", person: c.person ?? "" })),
    ...(gpu && gpu.from !== gpu.to ? [t(gpu.to ? "plan-app-gpu-on" : "plan-app-gpu-off")] : []),
    ...configDiff.map((d) => `${diffLabel(d.field)}: ${shortDigest(d.from)} → ${shortDigest(d.to)}`),
  ]);
  const vmDelete = $derived(/(^|-)delete$/.test((plan.vm as { action?: string } | undefined)?.action ?? ""));
  type Policy = Record<"hourly" | "daily" | "weekly" | "monthly", number>;
  const KINDS = ["hourly", "daily", "weekly", "monthly"] as const;
  const keeps = (p: Policy) => KINDS.filter((k) => p[k]).map((k) => t(`keep-${k}`, { count: p[k] })).join(", ") || t("snapshots-off");
  const schedule = $derived.by(() => {
    if (!plan.previous || !plan.policy || !Array.isArray(plan.datasets)) return null;
    const policy = plan.policy as Policy;
    const replaced = Object.entries(plan.previous as Record<string, Policy>).filter(([, old]) => KINDS.some((k) => old[k] !== policy[k]));
    return { policy, folders: plan.datasets as string[], replaced, prunes: replaced.some(([, old]) => KINDS.some((k) => old[k] > policy[k])) };
  });
</script>

{#snippet accessList(title: string, changes: AccessChange[])}
  {#if changes.length}
    <h3>{title}</h3>
    <ul class="packages">
      {#each changes as change (change.user + "/" + change.share)}
        <li><span><strong>{change.user}</strong> · {change.share}</span><span class="detail">{levelName(change.from)} → {levelName(change.to)}</span></li>
      {/each}
    </ul>
  {/if}
{/snippet}

<div class="review">
  {#if plan.identity && plan.action}
    <p>{t("ops-"+String(plan.action))} · {String(plan.dataset)}{plan.snapshot?"@"+plan.snapshot:""}{plan.target?" → "+plan.target:""}</p>
    {#if "affectedBytes" in plan}
      <p>{t("files-size")} · {typeof plan.affectedBytes === "number" ? bytes(plan.affectedBytes) : t("boot-unavailable")}</p>
    {/if}
    {#if Array.isArray(plan.properties)}<p>{plan.properties.join(" · ")}</p>{/if}
  {:else if typeof plan.multichannel==="boolean"}
    <p>{t("connect-multi")}</p>
  {:else if typeof plan.mirror === "string"}
    <p>{plan.mirror || t("ui-plan-review-locally-configured-source")} {t("ui-plan-review-signing-key-unchanged")}</p>
  {:else if typeof plan.revertSeconds === "number"}
    {@const v4 = plan.ipv4 as { method?: string; address?: string; gateway?: string; dns?: string[] } | undefined}
    {@const v6 = plan.ipv6 as { method?: string; address?: string; gateway?: string; dns?: string[] } | undefined}
    {#if typeof plan.outsideNetwork === "string" && v4?.address}
      <p class="note warning"><Icon name="triangle-alert" size={16} /><span>{t("net-outside", { address: v4.address.split("/")[0], network: plan.outsideNetwork })}</span></p>
    {/if}
    <dl>
      {#if plan.change === "address"}
        <dt>{t("plan-net-interface")}</dt><dd>{String(plan.interface)}</dd>
        {#if typeof plan.mtu === "number"}<dt>{t("net-mtu")}</dt><dd>{plan.mtu === 0 ? t("net-auto") : plan.mtu}</dd>{/if}
      {:else if plan.change === "bond"}
        <dt>{t("plan-net-bond")}</dt><dd>{String(plan.name)} · {t(`net-bond-${plan.mode === "802.3ad" ? "lacp" : plan.mode}`)}</dd>
        <dt>{t("net-bond-members")}</dt><dd>{(plan.members as string[]).join(", ")}</dd>
        {#if plan.takesAddressFrom}<dt>{t("plan-net-address-from")}</dt><dd>{String(plan.takesAddressFrom)}</dd>{/if}
      {:else if plan.change === "vlan"}
        <dt>VLAN</dt><dd>{t("net-vlan-on", { id: Number(plan.id), parent: String(plan.parent) })} · {String(plan.name)}</dd>
      {:else if plan.change === "lan-bridge"}
        <dt>{t("plan-net-bridge")}</dt><dd>{t("plan-net-bridge-detail", { name: String(plan.name), port: String(plan.port) })}</dd>
      {:else if plan.change === "remove"}
        <dt>{t("plan-net-remove")}</dt><dd>{String(plan.interface)}{(plan.ports as string[] | undefined)?.length ? ` · ${t("plan-net-ports-back", { ports: (plan.ports as string[]).join(", ") })}` : ""}</dd>
      {/if}
      {#if plan.change === "address" || plan.change === "vlan"}
        <dt>IPv4</dt><dd>{v4?.method === "manual" ? t("plan-net-fixed", { address: v4.address ?? "", gateway: v4.gateway || "–" }) : t("net-auto")}</dd>
        <dt>IPv6</dt><dd>{v6?.method === "manual" ? t("plan-net-fixed", { address: v6.address ?? "", gateway: v6.gateway || "–" }) : t(v6?.method === "off" ? "net-off" : "net-auto")}</dd>
        {#if v4?.dns?.length}<dt>{t("ui-plan-review-ipv4-dns")}</dt><dd>{v4.dns.join(", ")}</dd>{/if}
        {#if v6?.dns?.length}<dt>{t("ui-plan-review-ipv6-dns")}</dt><dd>{v6.dns.join(", ")}</dd>{/if}
      {/if}
    </dl>
    {#if plan.cutsOff === true}<p class="note warning"><Icon name="triangle-alert" size={16} /><span>{t("plan-net-cuts-off")}</span></p>{/if}
    <p class="note safe"><Icon name="shield" size={16} /><span>{t("plan-net-revert", { seconds: Number(plan.revertSeconds) })}</span></p>
  {/if}
  {#if typeof plan.lanAccess === "boolean" && "endpoint" in plan}
    <dl>
      <dt>{t("vpn-title")}</dt><dd>{plan.enabled ? t("plan-vpn-on", { endpoint: String(plan.endpoint), port: String(plan.port) }) : t("plan-vpn-off")}</dd>
      {#if plan.enabled}<dt>{t("vpn-lan")}</dt><dd>{plan.lanAccess ? t("plan-vpn-lan-yes") : t("plan-vpn-lan-no")}</dd>{/if}
    </dl>
  {/if}
  {#if plan.lostStorage}
    {@const lost = plan.lostStorage as { apps: string[]; vms: string[] }}
    {#if lost.apps.length}<p class="note warning">{t("smart-destroy-app-storage", { names: lost.apps.join(", ") })}</p>{/if}
    {#if lost.vms.length}<p class="note warning">{t("plan-removes-vms", { vms: lost.vms.join(", ") })}</p>{:else}<p class="hint">{t("plan-vms-unreadable")}</p>{/if}
  {/if}
  {#if plan.vm}<VmPlan {plan} {datasetName} />{/if}
  {#if lostCache}
    <p class="note warning"><Icon name="triangle-alert" size={16} /><span>{t("smart-cache-discard-loss", { folders: lostCache })}{#if plan.damaged}{" "}{t("smart-cache-discard-damaged")}{/if}</span></p>
    <p class="hint">{t(cacheGone ? "smart-cache-discard-backup" : "smart-cache-discard-reconnect")}</p>
  {/if}
  {#if plan.takes === "snapshot"}
    <dl>
      <dt>{t("snapshots-dataset")}</dt><dd>{datasetName(String(plan.dataset))}</dd>
      <dt>{t("snapshot-name")}</dt><dd>{String(plan.name)}</dd>
    </dl>
  {/if}
  {#if plan.removesSnapshot}<p>{t("snapshot-remove-hint")}</p>{/if}
  {#if schedule}
    <dl><dt>{t("snapshots-schedule")}</dt><dd>{keeps(schedule.policy)}</dd></dl>
    <dl><dt>{t("plan-schedule-folders")}</dt><dd>{schedule.folders.map(datasetName).join(", ")}</dd></dl>
    {#if schedule.replaced.length}
      <p class="note warning"><Icon name="triangle-alert" size={16} /><span>{t("plan-schedule-replaces")}</span></p>
      <ul class="packages">
        {#each schedule.replaced as [name, old] (name)}<li><span>{datasetName(name)}</span><span class="detail">{keeps(old)}</span></li>{/each}
      </ul>
      {#if schedule.prunes}<p class="note warning"><Icon name="trash-2" size={16} /><span>{t("plan-schedule-prunes")}</span></p>{/if}
    {/if}
  {/if}
  {#if textChanges.length && !plan.vm}
    <ul class="allowed">
      {#each textChanges as item, i (i)}<li>{item}</li>{/each}
    </ul>
  {/if}
  {#if changes}
    <dl><dt>{t("plan-update-released")}</dt><dd>{day(String(plan.released ?? ""))}</dd></dl>
    {#if typeof plan.summary === "string" && plan.summary}
      {@const lines = plan.summary.split(/(?:\n+|(?<=[.!?。！？])\s+|;\s+)/).filter(Boolean)}
      {#if lines.length === 1}<p>{lines[0]}</p>
      {:else}<ul class="release">{#each lines as line}<li>{line}</li>{/each}</ul>{/if}
    {/if}
    <p class="note safe"><Icon name="shield" size={16} /><span>{t(plan.replacesRestorePoint === true ? "plan-update-restore-point-replaced" : "plan-update-restore-point")}</span></p>
    <p class="note warning"><Icon name="power" size={16} /><span>{stoppedApps.length ? t("plan-update-restart-apps", { apps: stoppedApps.join(", ") }) : t("plan-update-restart")} {t("plan-update-downtime")}</span></p>
    <details>
      <summary>{t("plan-update-packages", { count: changes.length })}</summary>
      <ul class="packages">
        {#each changes as change (change.name)}<li><span>{change.name}</span><span class="detail">{change.from ? `${change.from} → ${change.to}` : t("plan-update-new", { version: change.to })}</span></li>{/each}
      </ul>
    </details>
  {/if}
  {#if point}
    <dl><dt>{t("plan-rollback-target")}</dt><dd>{point.before ? t("updates-release", { sequence: point.before.sequence, released: day(point.before.released) }) : t("plan-rollback-to-unknown")}</dd></dl>
    <p class="note safe"><Icon name="shield" size={16} /><span>{t("plan-rollback-keeps")}</span></p>
    <p class="note warning"><Icon name="triangle-alert" size={16} /><span>{t("plan-rollback-undoes")}{#if plan.hasVpnDevices} {t("plan-rollback-vpn")}{/if}</span></p>
    <p class="note warning"><Icon name="power" size={16} /><span>{t("plan-rollback-restart")}</span></p>
  {/if}
  {#if Array.isArray(plan.use)}
    <p class="note safe"><Icon name="shield" size={16} /><span>{t("plan-use-disks", { name: String(plan.pool) })}</span></p>
  {/if}
  {#if plan.readOnly}
    <p class="note safe"><Icon name="shield" size={16} /><span>{t(`plan-${plan.readOnly}-read-only`, { name: String(plan.pool) })}</span></p>
    {#if plan.older}
      <p class="note warning"><Icon name="triangle-alert" size={16} /><span>{olderState(typeof plan.lastChange === "number" ? plan.lastChange : null)}</span></p>
    {/if}
  {/if}
  {#if plan.erases === "replace"}
    {#if plan.older}
      <p class="note danger"><Icon name="triangle-alert" size={16} /><span>{t("pool-newer-on-missing", { disks: (plan.newerOn as string[]).join(", ") })}</span></p>
    {/if}
    <p class="note warning"><Icon name="triangle-alert" size={16} /><span>{t("plan-erases-replace", { serial: disks[0]?.serial ?? "" })}</span></p>
  {:else if plan.erases === "disk"}
    {@const role = plan.role as DiskRole | undefined}
    {#if role?.kind === "replaced"}
      <p class="note warning"><Icon name="triangle-alert" size={16} /><span>{roleNote(role)}</span></p>
    {/if}
    <p class="note danger"><Icon name="triangle-alert" size={16} /><span>{t("plan-erases-disk", { disk: [disks[0]?.model, identifier(disks[0]), typeof plan.device === "string" && plan.device ? `(${plan.device})` : ""].filter(Boolean).join(" ") })}</span></p>
  {:else if plan.erases === "parity"}
    <p class="note warning"><Icon name="triangle-alert" size={16} /><span>{t(plan.oldParity === false ? "plan-erases-parity-new" : "plan-erases-parity", { serial: disks[0]?.serial ?? "" })}</span></p>
  {:else if typeof plan.erases === "string" && !vmDelete}
    <p class="note warning"><Icon name="triangle-alert" size={16} /><span>{t("plan-erases")}</span></p>
  {/if}
  {#if plan.power === "restart" || plan.power === "shutdown"}
    {@const apps = (plan.apps as string[] | undefined) ?? []}
    {@const vms = (plan.vms as string[] | undefined) ?? []}
    <p class="note safe"><Icon name="power" size={16} /><span>{t(`plan-power-${plan.power}`)}</span></p>
    {#if apps.length}<p class="hint">{t(`plan-power-apps-${plan.power}`, { apps: apps.join(", ") })}</p>{/if}
    {#if vms.length}<p class="hint">{t(`plan-power-vms-${plan.power}`, { vms: vms.join(", ") })}</p>{/if}
  {/if}
  {#if plan.releases === true}
    {#if (plan.lost as string[] | undefined)?.length}<p class="note danger"><Icon name="triangle-alert" size={16} /><span>{t("plan-releases-lost", { disks: serials(plan.lost as string[]) })}</span></p>{/if}
    <p class="note safe"><Icon name="shield-check" size={16} /><span>{t("plan-releases")}</span></p>
    {#if (plan.shares as string[]).length}<p class="hint">{t("plan-removes-shares", { shares: (plan.shares as string[]).join(", ") })}</p>{/if}
    {#if plan.forgets}
      {@const { apps, stops, docker, vms, vmDisks, missing, backups } = plan.forgets as { apps: string[]; stops: string[]; docker: string[]; vms: string[]; vmDisks: string[]; missing: string[]; backups: string | null }}
      {#if missing.length}<p class="note warning"><Icon name="triangle-alert" size={16} /><span>{t("plan-forgets-missing", { disks: serials(missing) })}</span></p>{/if}
      {#if apps.length}<p class="hint">{t("plan-forgets-apps", { apps: apps.join(", ") })}</p>{/if}
      {#if vms.length}<p class="hint">{t("plan-forgets-vms", { vms: vms.join(", ") })}</p>{/if}
      {#if vmDisks.length}<p class="hint">{t("plan-forgets-vm-disks", { disks: serials(vmDisks) })}</p>{/if}
      {#if stops.length}<p class="hint">{t("plan-forgets-folders", { apps: stops.join(", ") })}</p>{/if}
      {#if docker.length}<p class="hint">{t("plan-forgets-docker", { apps: docker.join(", ") })}</p>{/if}
      {#if backups}<p class="hint">{t("plan-forgets-backups")}</p>{/if}
    {/if}
    {#if plan.nameTaken === true}<p class="hint">{t("plan-name-taken", { name: String(plan.formerName) })}</p>
    {:else if plan.formerName}<p class="hint">{t("plan-former-name", { name: String(plan.formerName) })}</p>
    {:else if plan.settingsStay === true}<p class="hint">{t("plan-settings-stay")}</p>{/if}
  {/if}
  {#if typeof plan.openFiles === "number"}
    <p class="hint">{t("plan-opens-files", { files: plan.openFiles, folders: Number(plan.openFolders), shares: (plan.shares as string[]).join(", ") })}</p>
    <p class="note safe"><Icon name="shield-check" size={16} /><span>{t("plan-opens-files-only-adds")}</span></p>
    {#if Number(plan.leftFiles) > 0}<p class="hint">{t("plan-opens-files-left", { count: Number(plan.leftFiles) })}</p>{/if}
    {#if plan.appData === true}<p class="note warning"><Icon name="triangle-alert" size={16} /><span>{t("pool-change-files-open-app-warning")}</span></p>{/if}
  {/if}
  {#if typeof plan.restoreFiles === "number"}
    <p class="hint">{t("plan-restores-files", { count: plan.restoreFiles })}</p>
  {/if}
  {#if plan.destroys === true}
    <p class="note danger"><Icon name="triangle-alert" size={16} /><span>{t("plan-destroys")}</span></p>
    {#if plan.unreadable === true}<p class="hint">{t("plan-unreadable")}</p>{/if}
    {#if dependents}
      <ul class="allowed">
        {#if dependents.shares.length}<li>{t("plan-removes-shares", { shares: dependents.shares.join(", ") })}</li>{/if}
        {#if dependents.apps.length}<li>{t("plan-removes-apps", { apps: dependents.apps.map((a) => a.name).join(", ") })}</li>{/if}
        {#if dependents.stops?.length}<li>{t("plan-forgets-folders", { apps: dependents.stops.map((a) => a.name).join(", ") })}</li>{/if}
        {#if dependents.vms.length}<li>{t("plan-removes-vms", { vms: dependents.vms.join(", ") })}</li>{/if}
        {#if dependents.libraryVms.length}<li>{t("plan-removes-vm-images", { vms: dependents.libraryVms.join(", ") })}</li>{/if}
        {#if dependents.libraryUnknown}<li>{t("plan-vm-images-unknown")}</li>{/if}
        {#if dependents.backups}<li>{t("plan-removes-backups", { dataset: dependents.backups })}</li>{/if}
        {#if dependents.datasets.length}<li>{t("plan-removes-datasets", { datasets: dependents.datasets.join(", ") })}</li>{/if}
        {#if dependents.replicas?.length}
          <li><strong>{t("ui-plan-review-all")} {dependents.replicas.length} {t("ui-plan-review-replication-datasets-recovery-points-and-clones")}</strong>
            <details><summary>{t("ui-plan-review-review-names-and-guids")}</summary>{#each dependents.replicas as identity}<div><code>{identity}</code></div>{/each}</details>
          </li>
        {/if}
        {#if dependents.snapshots}<li>{t("plan-removes-snapshots", { count: dependents.snapshots })}</li>{/if}
      </ul>
    {/if}
  {/if}
  {#if plan.cacheSafe === true}
    <p class="note safe"><Icon name="shield" size={16} /><span>{t("plan-cache-safe")}</span></p>
  {/if}
  {#if plan.specialRisk === true}
    <p class="note warning"><Icon name="triangle-alert" size={16} /><span>{t("plan-special-risk")}</span></p>
  {/if}
  {#if plan.noRedundancy === true}
    <p class="note warning"><Icon name="triangle-alert" size={16} /><span>{t("plan-no-redundancy")}</span></p>
  {/if}
  {#if plan.expands === true}
    <p class="note warning"><Icon name="info" size={16} /><span>{t("plan-expands")}</span></p>
  {/if}
  {#if plan.upgrade === true}
    <p class="note safe"><Icon name="shield" size={16} /><span>{t("plan-upgrade")}</span></p>
  {/if}
  {#if typeof plan.estimateSeconds === "number"}
    <dl><dt>{t("plan-takes")}</dt><dd>{t("plan-burn-in-estimate", { hours: Math.max(1, Math.round(plan.estimateSeconds / 3600)) })}</dd></dl>
  {/if}
  {#if typeof plan.addedBytes === "number" && plan.addedBytes > 0}
    <dl><dt>{t("plan-added")}</dt><dd>{bytes(plan.addedBytes)}</dd></dl>
  {/if}
  {#if removedDisks.length}
    <h3>{t("plan-removed-disks")}</h3>
    <ul class="disks">
      {#each removedDisks as disk (disk.id ?? disk.serial + disk.model)}
        <li><Icon name="hard-drive" size={16} /><span>{disk.model || t("disk-unnamed")} · <strong>{identifier(disk) || "–"}</strong></span><span class="detail">{bytes(disk.sizeBytes)}</span></li>
      {/each}
    </ul>
  {/if}
  {#if Array.isArray(plan.effective) && !plan.guest}
    {@const people = plan.effective as EffectiveAccess[]}
    <h3>{t("plan-share-access")}</h3>
    {#if people.some((p) => p.level !== "none")}
      <ul class="allowed">
        {#each people as person (person.user)}
          <li><strong>{person.user}</strong> · {describeAccess(person)}</li>
        {/each}
      </ul>
    {:else}
      <p class="hint">{t("plan-share-access-none")}</p>
    {/if}
  {/if}
  {#if folderShare}
    <h3>{t("plan-share-access")}</h3>
    <ul class="allowed">
      {#each folderShare.users as user (user)}
        <li><strong>{user}</strong> · {levelName(folderShare.editors?.includes(user) ? "write" : "read")}</li>
      {/each}
    </ul>
    {#if replacement}
      <p class="note warning"><Icon name="triangle-alert" size={16} /><span>
        {t("smart-people-files", { count: replacement.files })}<br />
        {t("smart-people-gains", { names: replacement.gains.join(", ") || t("smart-people-nobody") })}<br />
        {t("smart-people-loses", { names: replacement.loses.join(", ") || t("smart-people-nobody") })}
        {#if replacement.deletedAccounts}<br />{t("smart-people-deleted", { count: replacement.deletedAccounts })}{/if}
      </span></p>
      <p class="hint">{t("smart-people-closed")}</p>
    {/if}
  {/if}
  {#if typeof plan.recycleDays==="number"}<p>{t("ops-recycle")} · {plan.recycleDays || t("ops-off")}</p>{/if}
  {#if plan.guest === "read" || plan.guest === "write"}
    <p class="note warning"><Icon name="globe" size={16} /><span>{t(`plan-guest-${plan.guest}`)}</span></p>
  {/if}
  {#if plan.requiresSignIn === true}
    <p class="note warning"><Icon name="lock" size={16} /><span>{t("plan-requires-sign-in", { share: String(plan.name) })}</span></p>
  {/if}
  {#if nfsClients.length && !plan.guest}
    <p class="note warning"><Icon name="network" size={16} /><span>{t("plan-nfs-no-sign-in", { clients: nfsClients.join(", ") })}</span></p>
  {/if}
  {#if group?.deleted}
    <p class="note warning"><Icon name="users" size={16} /><span>{t("plan-group-deleted", { name: group.name })}</span></p>
  {:else if group}
    <ul class="allowed">
      {#if !group.id}<li>{t("plan-group-new", { name: group.name })}</li>{:else if group.from !== group.name}<li>{t("plan-group-renamed", { from: group.from ?? "", name: group.name })}</li>{/if}
      {#if group.added?.length}<li>{t("plan-group-added", { people: group.added.join(", ") })}</li>{/if}
      {#if group.removed?.length}<li>{t("plan-group-removed", { people: group.removed.join(", ") })}</li>{/if}
    </ul>
  {/if}
  {@render accessList(t("plan-access-lost"), lostAccess)}
  {@render accessList(t("plan-access-changed"), otherAccess)}
  {#if withdraws}
    <p class="hint">{t("plan-access-now")}</p>
  {:else if group && !accessChanges.length}
    <p class="hint">{t("plan-access-same")}</p>
  {/if}
  {#if plan.adopts === true}
    <p class="note warning"><Icon name="triangle-alert" size={16} /><span>{t("plan-adopts")}</span></p>
  {/if}
  {#if missing.length}
    <p class="note warning"><Icon name="triangle-alert" size={16} /><span>{t("plan-missing-disks", { disks: missing.join(", "), count: missing.length })}</span></p>
  {/if}
  {#if plan.fromParity === true}
    <div class="note warning">
      <Icon name="triangle-alert" size={16} />
      <div>
        <span>{lastParity?.at ? t("plan-from-parity", { when: relativeTime(Number(lastParity.at)), serial: old?.serial ?? "" }) : t("plan-from-parity-never")}</span>
        {#if lastParity?.failed}<span> {t("plan-from-parity-failed")}</span>{/if}
      </div>
    </div>
  {/if}
  {#if plan.fromParity === true && plan.encrypted === true}
    <p class="note safe"><Icon name="lock" size={16} /><span>{t("plan-replace-encrypted")}</span></p>
  {/if}
  {#if typeof plan.importName === "string" && plan.importName && plan.importName !== plan.name}
    <dl><dt>{t("plan-name")}</dt><dd>{plan.importName}</dd></dl>
    <p class="hint">{t("import-name-temporary", { name: String(plan.name) })}</p>
  {/if}
  {#if plan.adoptsPool === true}
    <dl><dt>{t("plan-name")}</dt><dd>{String(plan.name)}</dd></dl>
    <p class="note safe"><Icon name="shield" size={16} /><span>{t("import-pool-use-hint")}</span></p>
  {/if}
  {#if typeof plan.writes === "string"}
    <p class="note safe"><Icon name="shield" size={16} /><span>{t("plan-writes-nothing")}</span></p>
  {/if}
  {#if typeof plan.keeps === "string"}
    <p class="note safe"><Icon name="shield" size={16} /><span>{t("plan-keeps-files")}</span></p>
  {/if}
  {#if plan.removeLocalOnly === true}
    <p class="note"><Icon name="info" size={16} /><span>{t("plan-app-remove-local")}</span></p>
  {:else if plan.keepData === false}
    <p class="note warning"><Icon name="triangle-alert" size={16} /><span>{t("plan-app-delete-data", { dataset: datasetName(String(plan.dataset ?? "")) })}</span></p>
  {:else if plan.keepData === true}
    <p class="note safe"><Icon name="shield" size={16} /><span>{t("plan-app-keep-data", { dataset: datasetName(String(plan.dataset ?? "")) })}</span></p>
  {/if}
  {#if typeof plan.hostNetwork === "string"}
    <p class="note warning"><Icon name="network" size={16} /><span>{t("plan-app-host-network", { reason: plan.hostNetwork })}</span></p>
  {/if}
  {#if typeof plan.vpnTunnel === "string"}
    <p class="note warning"><Icon name="shield" size={16} /><span>{t("plan-app-vpn-tunnel", { reason: plan.vpnTunnel })}</span></p>
  {/if}
  {#if expansions.length}
    <div class="note warning">
      <Icon name="triangle-alert" size={16} />
      <div><span>{t("plan-app-expansions")}</span><ul>{#each expansions as x, i (i)}<li>{describeExpansion(x)}</li>{/each}</ul></div>
    </div>
  {/if}
  {#if typeof plan.ownImage === "string"}
    <p class="note"><Icon name="info" size={16} /><span>{t("plan-app-own-image", { image: plan.ownImage })}</span></p>
  {/if}
  {#if plan.manualMigrations === true && typeof plan.to === "string"}
    <p class="note warning"><Icon name="info" size={16} /><span>{t("plan-app-migrations")}</span></p>
  {/if}
  {#if plan.downtimeNotice === true}
    <p class="note warning"><Icon name="triangle-alert" size={16} /><span>{t("plan-app-move-downtime")}</span></p>
  {/if}
  {#if plan.protectionWarning === "unprotected"}
    <p class="note warning"><Icon name="triangle-alert" size={16} /><span>{t("plan-app-move-unprotected")}</span></p>
  {:else if plan.protectionWarning === "less-protected"}
    <p class="note warning"><Icon name="triangle-alert" size={16} /><span>{t("plan-app-move-less-protected")}</span></p>
  {/if}
  {#if typeof plan.fromDataset === "string" && typeof plan.toDataset === "string"}
    <dl><dt>{t("plan-app-move-storage")}</dt><dd class="mono">{datasetName(plan.fromDataset)} → {datasetName(plan.toDataset)}</dd></dl>
  {/if}
  {#if typeof plan.from === "string" && typeof plan.to === "string" && typeof plan.dataset === "string"}
    {@const versions = [plan.from, plan.to].map(shownVersion).filter(Boolean)}
    {#if sameAppVersion(plan.from, plan.to)}
      <dl><dt>{t("plan-app-version")}</dt><dd>{versions[0]} · {t("apps-update-setup")}</dd></dl>
    {:else if versions.length}
      <dl><dt>{t("plan-app-version")}</dt><dd>{versions.join(" → ")}</dd></dl>
    {/if}
  {:else if typeof plan.from === "string" && typeof plan.to === "string"}
    <dl><dt>{t("plan-app-update-policy")}</dt><dd>{plan.from} → {plan.to}</dd></dl>
  {:else if typeof plan.version === "string" && shownVersion(plan.version)}
    <dl><dt>{t("plan-app-version")}</dt><dd>{shownVersion(plan.version)}</dd></dl>
  {/if}
  {#if typeof plan.webUrl === "string"}
    <dl><dt>{t("plan-app-web")}</dt><dd>{plan.webUrl}</dd></dl>
  {/if}
  {#if createShares.length}
    <p class="note safe"><Icon name="folder-plus" size={16} /><span>{t("plan-app-create-shares", { shares: createShares.join(", ") })}</span></p>
  {/if}
  {#if configureLines.length}
    <h3>{t("plan-app-changes")}</h3>
    <ul class="allowed">{#each configureLines as line, i (i)}<li>{line}</li>{/each}</ul>
  {/if}
  {#if allowed.length}
    <h3>{t("plan-app-allowed")}</h3>
    <ul class="allowed">{#each allowed as line, i (i)}<li>{line}</li>{/each}</ul>
    {#if capabilities.length}<details><summary>{t("net-advanced")}</summary><code>{capabilities.join(" · ")}</code></details>{/if}
  {/if}
  {#if typeof plan.name === "string" && layout}
    <dl><dt>{t("plan-name")}</dt><dd>{plan.name}</dd></dl>
    <dl>
      <dt>{t("plan-layout")}</dt>
      <dd>{t("plan-layout-value", { layout: t(`layout-${layout}`), kind: t(`kind-${plan.kind}`) })}</dd>
    </dl>
  {/if}
  {#if typeof plan.usedPerDiskBytes === "number"}
    <p class="note warning"><Icon name="hard-drive" size={16} /><span>{t("plan-uneven-disks", { size: bytes(plan.usedPerDiskBytes) })}</span></p>
  {/if}
  {#if typeof plan.capacityBytes === "number"}
    <dl><dt>{t("plan-capacity")}</dt><dd>{bytes(plan.capacityBytes)}</dd></dl>
  {/if}
  {#if typeof plan.path === "string" && !isApp}
    <dl><dt>{t("plan-path")}</dt><dd>{plan.path}</dd></dl>
    {#if typeof plan.quotaGiB === "number"}<dl><dt>{t("ui-plan-review-dataset-quota-including-snapshots")}</dt><dd>{plan.quotaGiB} GiB</dd></dl>{/if}
  {/if}
  {#if layout}<p class="hint">{t(`layout-${layout}-hint`)}</p>{/if}
  {#if old}
    <h3>{t("plan-replaces")}</h3>
    <ul class="disks">
      <li>
        <Icon name="triangle-alert" size={16} />
        <span>{old.present ? old.model || t("disk-unnamed") : t("plan-old-missing-disk")} · <strong>{old.serial || "–"}</strong></span>
        <span class="detail">{old.present ? bytes(old.sizeBytes) : t("plan-old-missing")}</span>
      </li>
    </ul>
  {/if}
  {#if disks.length}
    <h3>{old ? t("plan-replacement") : t("plan-disks", { count: disks.length })}</h3>
    <ul class="disks">
      {#each disks as disk (disk.id ?? disk.serial + disk.model)}
        <li>
          <Icon name="hard-drive" size={16} />
          <span>{disk.model || t("disk-unnamed")} · <strong>{identifier(disk) || "–"}</strong></span>
          <span class="detail">{bytes(disk.sizeBytes)}{disk.filesystem ? ` · ${disk.filesystem}` : ""}</span>
        </li>
      {/each}
    </ul>
  {/if}
  {#if untouched.length}
    <h3>{t("plan-untouched", { count: untouched.length })}</h3>
    <ul class="disks">
      {#each untouched as disk (disk.id ?? disk.serial + disk.model)}
        <li>
          <Icon name="lock" size={16} />
          <span>{disk.model || t("disk-unnamed")} · <strong>{identifier(disk) || "–"}</strong></span>
          <span class="detail">{bytes(disk.sizeBytes)}</span>
        </li>
      {/each}
    </ul>
  {/if}
  {#if steps.length && !plan.power}
    <ol class="steps">{#each steps as step (step)}<li>{t(`plan-step-${step}`)}</li>{/each}</ol>
  {/if}
  {#if images.length}
    <details>
      <summary>{t("plan-app-images", { count: images.length })}</summary>
      {#each images as image (image)}<pre>{image}</pre>{/each}
    </details>
  {/if}
  {#if commands.length}
    <details>
      <summary>{t("plan-commands")}</summary>
      {#each commands as command, i (i)}<pre>{command.join(" ")}</pre>{/each}
    </details>
  {/if}
</div>

<style>
  ul.release { padding-inline-start: 1.4em; }
  .review { display: flex; flex-direction: column; gap: var(--enz-space-5); color: var(--enz-text); }
  .note { margin: 0; display: flex; gap: var(--enz-space-3); align-items: flex-start; padding: var(--enz-space-4) var(--enz-space-5); border-radius: var(--enz-shape-row); }
  .note :global(.icon) { flex: none; margin-top: 2px; }
  .warning { background: var(--enz-warning-soft); color: var(--enz-tone-warning-fg); }
  .safe { background: var(--enz-success-soft); color: var(--enz-tone-success-fg); }
  .danger { background: var(--enz-danger-soft); color: var(--enz-tone-error-fg); font-weight: var(--enz-weight-semibold); }
  .hint { margin: 0; font-size: var(--enz-text-label); color: var(--enz-text-muted); }
  .packages { margin: var(--enz-space-3) 0 0; padding: 0; list-style: none; display: flex; flex-direction: column; gap: var(--enz-space-2); max-height: 30vh; overflow: auto; }
  .packages li { display: flex; justify-content: space-between; gap: var(--enz-space-6); }
  .packages .detail { font-size: var(--enz-text-label); color: var(--enz-text-muted); font-variant-numeric: tabular-nums; }
  dl { margin: 0; display: grid; grid-template-columns: fit-content(60%) 1fr; gap: var(--enz-space-3) var(--enz-space-6); }
  dt { color: var(--enz-text-muted); }
  dd { margin: 0; text-align: end; overflow-wrap: anywhere; }
  h3 { margin: 0; font-size: var(--enz-text-footnote); font-weight: var(--enz-weight-semibold); color: var(--enz-text-muted); }
  ul, ol { margin: 0; padding: 0; }
  .disks { list-style: none; display: flex; flex-direction: column; gap: var(--enz-space-3); }
  .disks li { display: grid; grid-template-columns: 20px 1fr; column-gap: var(--enz-space-3); align-items: center; }
  .disks strong { font-weight: var(--enz-weight-semibold); }
  .allowed { overflow-wrap: anywhere; padding-inline-start: var(--enz-space-8); display: flex; flex-direction: column; gap: var(--enz-space-2); }
  .note ul { margin: var(--enz-space-2) 0 0; padding-inline-start: var(--enz-space-7); }
  .disks .detail { grid-column: 2; font-size: var(--enz-text-label); color: var(--enz-text-muted); }
  .steps { padding-inline-start: var(--enz-space-8); display: flex; flex-direction: column; gap: var(--enz-space-2); }
  details { font-size: var(--enz-text-label); color: var(--enz-text-muted); }
  summary { cursor: pointer; width: fit-content; padding-inline: var(--enz-space-2); border-radius: var(--enz-shape-row); }
  summary:focus-visible { outline: var(--enz-stroke-focus-ring) solid var(--enz-focus-ring); }
  pre { margin: var(--enz-space-2) 0 0; white-space: pre-wrap; word-break: break-all; font-size: var(--enz-text-label); }
</style>
