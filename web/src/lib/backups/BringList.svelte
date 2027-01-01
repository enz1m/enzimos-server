<script lang="ts">
  import { backupHomes, homeOptions, homeLabel } from "../storage/homes";
  // What is back, what comes next and what needs an answer. Stands in for the
  // Backups page until the list is finished.
  import { api, iconUrl } from "../api/client";
  import { describe } from "../errors";
  import { bytes } from "../format";
  import { currentLocale, t } from "../i18n";
  import { Button, Dialog, Icon, Meter, PageHeader, Question, Row, Section, showToast } from "../ui";
  import { isApp, isFolder, smartName, kindText, nameOf, needsShare, poolOf, takes, timeLeft, useText, type Part } from "./bring";
  import Protection from "./Protection.svelte";
  import Choice from "./Choice.svelte";
  import type { Source } from "../settings/cloudRestore";
  import type { CloudStatus } from "./model";
  import { cloudTitle } from "./names";
  import type { LocalPlace } from "./overview";

  let { dest, places, sources, nowSec, demo = false, onopenshares, onchanged }: { dest: CloudStatus; places: LocalPlace[]; sources: Source[]; nowSec: number; demo?: boolean; onopenshares?: (item: Part) => void; onchanged: () => void } = $props();

  const bring = $derived(dest.bring!);
  const job = $derived(dest.job && !dest.job.done && dest.job.action === "bring" ? dest.job : undefined);
  const count = (state: Part["state"]) => bring.items.filter((i) => i.state === state).length;
  const kept = $derived(bring.items.filter((i) => i.state === "kept"));
  const moving = (i: Part) => i.id === dest.bringing && i.state === "waits";
  // One that waits with an error is tried again and again, maybe for a pool that never returns.
  const held = (i: Part) => i.state === "failed" || (i.state === "waits" && !!i.error && !moving(i));
  const open = $derived(bring.items.filter(held).length);
  const stuck = $derived(open > 0 && !bring.items.some((i) => i.state === "waits" && !held(i)));
  const since = $derived(new Date(bring.since * 1000).toLocaleDateString(currentLocale(), { day: "numeric", month: "long" }));
  const left = $derived(timeLeft(bring, dest.bringing, job, nowSec));
  const leftText = $derived(left === null ? "" : left >= 5400 ? t("bring-left-hours", { count: Math.round(left / 3600) }) : t("bring-left-minutes", { count: Math.max(1, Math.round(left / 60)) }));
  const list = (names: string[]) => new Intl.ListFormat(currentLocale()).format(names);
  const result = (i: Part) => (typeof i.result === "object" ? i.result : undefined);
  const incomplete = $derived(bring.items.some((i) => result(i)?.badCount));
  const stayed = $derived(bring.rest?.stayed ?? []);
  const unsaved = $derived(bring.rest?.unsaved ?? []);
  const unread = $derived(bring.rest?.pools ?? []);
  const rest = $derived([
    stayed.length ? t("bring-part-help", { names: list(stayed.map((i) => i.name)) }) : "",
    unsaved.length ? t("bring-unsaved", { names: list(unsaved) }) : "",
    unread.length ? t("bring-unread", { names: list(unread.map(name => label(name))) }) : "",
  ].filter(Boolean).join(" "));
  const head = $derived(
    bring.ended
      ? incomplete
        ? { tone: "warn", icon: "triangle-alert", title: t("bring-incomplete"), text: `${t("bring-incomplete-help")} ${rest}` }
        : kept.length
          ? { tone: "warn", icon: "triangle-alert", title: t("bring-done-kept", { count: kept.length }), text: `${t("bring-done-kept-help", { names: list(kept.map(nameOf)) })} ${rest}` }
          : rest
            ? { tone: "warn", icon: "triangle-alert", title: t(stayed.length || unsaved.length ? "bring-part" : "bring-chosen"), text: rest }
            : { tone: "ok", icon: "circle-check", title: t(bring.rest?.skipped === false ? "bring-done" : "bring-chosen"), text: t("bring-done-help") }
      : stuck
        ? { tone: "warn", icon: "triangle-alert", title: t("bring-stuck", { count: open }), text: t("bring-stuck-help", { since }) }
        : { tone: "calm", icon: "rotate-ccw", title: t("bring-running"), text: [t("bring-running-count", { back: count("back"), total: bring.items.length - kept.length }), leftText, t("bring-running-help", { since })].filter(Boolean).join(" ") },
  );
  const groups = $derived(
    ([["folders", /^(share|folder|smart):/], ["apps", /^(app|custom):/], ["vms", /^vm:/]] as const)
      .map(([id, kind]) => ({ id, items: bring.items.filter((i) => kind.test(i.id)) }))
      .filter((g) => g.items.length),
  );
  const newest = $derived(bring.items.map((i) => i.time).sort().at(-1)!);
  const date = (time: string) => new Date(time).toLocaleString(currentLocale(), { dateStyle: "long", timeStyle: "short" });

  const taken = (i: Part) => i.state === "kept" && bring.items.some((o) => o !== i && o.state === "back" && o.place === i.place);
  function text(i: Part): string {
    const size = i.bytes === null ? "" : bytes(i.bytes);
    const bad = result(i)?.badCount ?? 0;
    return [
      moving(i) && job?.phase === "locked" ? `${t("backups-place-busy")} · ${t("backups-place-busy-help").replace(/[.。।]$/, "")}` : moving(i) && job?.phase === "making" ? t(i.smart?.kind === "parity" ? "step-syncing" : "bring-making") : moving(i) && job?.total ? t("bring-progress", { done: bytes(job.bytes), total: bytes(job.total) }) : size,
      i.time.slice(0, 10) !== newest.slice(0, 10) ? t("bring-older", { date: new Date(i.time).toLocaleDateString(currentLocale(), { dateStyle: "long" }) }) : "",
      isFolder(i.id) && !smartName(i.place) && pools.some((p) => p.smart) ? t("bring-smart-name") : "",
      i.error && !taken(i) ? i.error.replace(/\.$/, "") : "",
      i.state === "failed" && i.missing ? t("bring-missing", { size: bytes(i.missing), pool: label(poolOf(i.place)) }) : "",
      bad ? t("bring-bad", { count: bad }) : "",
      i.state === "back" && i.id.startsWith("vm:") ? t("bring-vm-off") : "",
      taken(i) ? t("bring-same-name", { name: i.place.split("/").pop()! }) : "",
      result(i)?.approve ? t(i.id.startsWith("custom:") ? "bring-app-off" : "bring-app-install") : "",
      result(i)?.removed ? t("backups-app-removed") : "",
      ...(result(i)?.uses ?? []).map((u) => t(...useText(u))),
      result(i)?.shortDisk ? t("bring-vm-short") : "",
      result(i)?.without ? t("bring-vm-without") : "",
      i.smart?.kind && i.smart.kind !== "ordinary" && result(i)?.kind && i.smart.kind !== result(i)!.kind ? t("bring-kind-now", { kind: t(kindText(result(i)!.kind!)) }) : "",
      result(i)?.absent?.length ? t("bring-people-absent", { names: list(result(i)!.absent!) }) : "",
      needsShare(i, sources) ? t("bring-share-again") : "",
    ].filter(Boolean).join(" · ");
  }

  const destinations = $derived(places.filter(p => !p.disk));
  const options = $derived(homeOptions($backupHomes, destinations.map(p => p.name)));
  const pools = $derived(options.map(o => destinations.find(p => p.name === o.value)!));
  const label = (name: string) => options.find(o => o.value === name)?.label ?? homeLabel($backupHomes, name);
  const others = (i: Part) => pools.filter((p) => (p.name !== poolOf(i.place) || (p.smart && isFolder(i.id) && !i.smart?.kind)) && (!isFolder(i.id) || !p.smart || smartName(i.place)) && takes(p, i.id));
  const movable = (i: Part) => others(i).length > 0 && (!isApp(i.id) || !!i.missing || !destinations.some((p) => p.name === poolOf(i.place) && takes(p, i.id)) || !!i.error?.startsWith("Apps need ") || !!i.error?.includes("not enough free space"));
  const fits = (i: Part, p: LocalPlace) => i.bytes === null || i.bytes < p.free;

  let busy = $state(false);
  let ending = $state(false), endError = $state("");
  let moved = $state<Part | null>(null), moveOpen = $state(false), target = $state("");
  let shown = $state<Part | null>(null), filesOpen = $state(false);

  async function send(action: string, params: object = {}) {
    if (demo) return true;
    busy = true;
    try {
      await api.cloudBackup(action, { destinationId: dest.id, ...params });
      onchanged();
      return true;
    } catch (e) {
      if (action === "bring-end" && ending) endError = describe(e);
      else showToast("error", describe(e));
      return false;
    } finally {
      busy = false;
    }
  }
</script>

{#snippet part(i: Part)}
  <Row title={nameOf(i)} subtitle={text(i) || undefined} icon={{ a: "box", v: "monitor", c: "box" }[i.id[0]] ?? "folder"} leading={i.id.startsWith("app:") ? tile : undefined}>
    {#snippet trailing()}
      {#if result(i)?.bad?.length}<Button onclick={() => { shown = i; filesOpen = true; }}>{t("bring-files")}</Button>{/if}
      {#if needsShare(i, sources) && onopenshares}<Button onclick={() => onopenshares?.(i)}>{t("bring-share-button")}</Button>{/if}
      {#if held(i) && bring.ending}<span class="muted">{t("bring-item-left")}</span>
      {:else if held(i)}
        {#if movable(i)}<Button disabled={busy} onclick={() => { moved = i; target = others(i).find((p) => fits(i, p))?.name ?? ""; moveOpen = true; }}>{t("bring-another-pool")}</Button>{/if}
        {#if isApp(i.id) && result(i)?.badCount}<Button disabled={busy} onclick={() => send("bring-again", { item: i.id, acceptPartial: true })}>{t("bring-use-partial")}</Button>{/if}
        <Button disabled={busy} onclick={() => send("bring-again", { item: i.id })}>{t("backups-retry")}</Button>
      {:else if moving(i)}<span class="bar"><Meter label={nameOf(i)} value={job?.bytes ?? 0} max={job?.total || 1} /></span>
      {:else if i.state === "waits"}<span class="muted">{t("backups-item-waiting")}</span>
      {:else if result(i)?.badCount}<span class="incomplete"><Icon name="triangle-alert" size={16} />{t("vm-backup-incomplete")}</span>
      {:else}<span class="good"><Icon name={i.state === "back" ? "circle-check" : "check"} size={16} />{t(i.state === "back" ? "bring-item-back" : "bring-item-kept")}</span>{/if}
    {/snippet}
  </Row>
  {#snippet tile()}<img class="tile" src={iconUrl(i.id.slice(4))} alt="" />{/snippet}
{/snippet}

<PageHeader title={t("backups-title")}>
  {#snippet actions()}
    {#if bring.ended}<Button size="lg" variant="primary" disabled={busy} onclick={() => send("bring-end")}>{t("done")}</Button>
    {:else}<Button size="lg" disabled={bring.ending} onclick={() => { endError = ""; ending = true; }}>{t("bring-end")}</Button>{/if}
  {/snippet}
</PageHeader>

<div class="verdict {head.tone}" role="status">
  <span class="big"><Icon name={head.icon} size={26} /></span>
  <div><h2>{head.title}</h2><p>{head.text}</p></div>
</div>

<Section title={t("bring-list-from", { place: cloudTitle(dest, $backupHomes), date: date(newest) })}>
  {#each groups as g (g.id)}
    <h3>{t(`backups-group-${g.id}`)}</h3>
    {#each g.items as i (i.id)}{@render part(i)}{/each}
  {/each}
</Section>

{#if stayed.length}
  <Section title={t("bring-stayed")}>
    {#each stayed as i (i.id)}<Row title={i.name} subtitle={[i.time ? date(i.time) : "", i.path].filter(Boolean).join(" · ") || undefined} icon="folder" />{/each}
    <p class="hand">{t("bring-by-hand", { done: t("done"), open: t("backups-bring-back"), action: t("backups-restore-title") })}</p>
  </Section>
{/if}

<Question
  bind:open={ending}
  icon="rotate-ccw"
  title={t("bring-end-title")}
  text={t("bring-end-help", { names: list(bring.items.filter((i) => i.state === "waits" || i.state === "failed").map(nameOf)) })}
  confirm={t("bring-end-confirm")}
  {busy}
  error={endError}
  onconfirm={async () => { if (await send("bring-end")) ending = false; }}
/>

<Dialog bind:open={moveOpen} icon="database" title={t("bring-move-title", { name: moved ? nameOf(moved) : "" })}>
  <div class="stack">
    {#if moved && isFolder(moved.id) && !smartName(moved.place) && pools.some((p) => p.smart)}<p>{t("bring-smart-name")}</p>{/if}
    {#each moved ? others(moved) : [] as p (p.path)}
      <Choice bind:picked={target} name="bring-move" value={p.name} icon="database" title={t("backups-place-pool", { name: label(p.name) })} text={t(fits(moved!, p) ? "bring-pool-free" : "backup-setup-small", { free: bytes(p.free) })} disabled={!fits(moved!, p)} />
      {#if moved && target === p.name && isFolder(moved.id)}<Protection item={moved} pool={p} />{/if}
    {/each}
  </div>
  {#snippet actions()}
    <Button onclick={() => (moveOpen = false)}>{t("ui-cloud-cancel")}</Button>
    <Button variant="primary" disabled={busy} invalid={!target} onclick={async () => { if (moved && (await send("bring-again", { item: moved.id, place: [target, ...moved.place.split("/").slice(1)].join("/") }))) moveOpen = false; }}>{t("bring-back")}</Button>
  {/snippet}
</Dialog>

<Dialog bind:open={filesOpen} icon="triangle-alert" title={t("bring-bad-title")}>
  <p>{t("bring-bad-help")}</p>
  <p class="names">
    {#each (shown && result(shown)?.bad) ?? [] as name, n (n)}<span>{name}</span>{/each}
    {#if shown && result(shown)!.badCount! > result(shown)!.bad!.length}<span>{t("backups-tried-more", { count: result(shown)!.badCount! - result(shown)!.bad!.length })}</span>{/if}
  </p>
  {#snippet actions()}<Button variant="primary" onclick={() => (filesOpen = false)}>{t("done")}</Button>{/snippet}
</Dialog>

<style>
  .verdict { display: flex; align-items: center; gap: 16px; padding: 18px 20px; border-radius: var(--enz-shape-card); background: var(--enz-surface); }
  .verdict > div { flex: 1; min-width: 0; overflow-wrap: anywhere; }
  h2 { margin: 0; font-size: var(--enz-text-title); font-weight: var(--enz-weight-semibold); }
  .verdict p { margin: 3px 0 0; color: var(--enz-text-muted); }
  .big { display: grid; flex: none; place-items: center; width: 52px; height: 52px; border-radius: 50%; background: var(--enz-accent-soft); color: var(--enz-accent-ink-on-soft); }
  .ok .big { background: var(--enz-success-soft); color: var(--enz-tone-success-fg); }
  .warn .big { background: var(--enz-warning-soft); color: var(--enz-tone-warning-fg); }
  h3 { margin: 0; padding: 14px 10px 4px; font-size: var(--enz-text-label); font-weight: var(--enz-weight-semibold); color: var(--enz-text-muted); }
  h3:first-child { padding-top: 4px; }
  .tile { display: block; width: 24px; height: 24px; border-radius: 6px; }
  .bar { width: 150px; }
  .incomplete, .good { display: inline-flex; align-items: center; gap: 6px; }
  .good > :global(.icon) { color: var(--enz-tone-success-fg); }
  .hand { margin: 0; padding: 10px; font-size: var(--enz-text-footnote); color: var(--enz-text-muted); }
  .muted { color: var(--enz-text-muted); }
  .stack { display: grid; gap: var(--enz-space-5); }
  .names { display: grid; gap: 4px; max-height: 200px; margin-top: 8px; overflow: auto; font-size: var(--enz-text-footnote); text-align: start; overflow-wrap: anywhere; }
  @media (max-width: 640px) { .verdict { align-items: flex-start; } .bar { width: 72px; } }
</style>
