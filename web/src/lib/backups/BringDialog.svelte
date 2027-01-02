<script lang="ts">
  import { backupHomes, homeOptions, homeLabel } from "../storage/homes";
  // Whole folders, apps and virtual machines from a backup: what, where to, and
  // what happens to things that are here already.
  import { untrack } from "svelte";
  import { api, ApiFailure, keepAsking } from "../api/client";
  import { describe } from "../errors";
  import { bytes } from "../format";
  import { currentLocale, t } from "../i18n";
  import type { Source } from "../settings/cloudRestore";
  import { Button, Dialog, Icon, SelectField } from "../ui";
  import { able, goesTo, isApp, isFolder, isFull, isHere, isWide, onlyData, smartName, nameOf, poolOf, takes, useText, wanted, type Contents, type Found, type Person } from "./bring";
  import Protection from "./Protection.svelte";
  import Choice from "./Choice.svelte";
  import type { CloudStatus } from "./model";
  import { cloudTitle, named } from "./names";
  import type { LocalPlace } from "./overview";
  import WhatList, { sum } from "./WhatList.svelte";

  let {
    open = $bindable(false),
    initial,
    dests,
    sources,
    places,
    demo,
    onopenpools,
    onstarted,
  }: {
    open?: boolean;
    initial: { place: string; snapshot: string };
    dests: CloudStatus[];
    sources: Source[];
    places: LocalPlace[];
    demo?: Contents;
    onopenpools?: () => void;
    onstarted: () => void;
  } = $props();

  let from = $state("");
  let found = $state<Contents | null>(null);
  let except = $state<string[]>([]);
  let step = $state(0);
  let moves = $state<Record<string, string>>({});
  let there = $state("keep");
  let error = $state(""), busy = $state(false);
  let asked = 0;
  let busyPlace = $state(false);

  $effect(() => {
    if (open) untrack(() => {
      const selected = dests.some((d) => (d.id ?? "default") === initial.place);
      from = selected ? initial.place : dests[0]?.id ?? "default";
      void read("", selected ? initial.snapshot : "");
    });
  });

  // Another backup task may be running first: a short check needs no words, a
  // long one is named while this keeps asking.
  async function contents(snapshot: string, still: () => boolean) {
    for (let tries = 1; still(); tries++) {
      try {
        const status = await api.cloudBackup<CloudStatus>("contents", { destinationId: from, snapshot });
        if (still()) error = "";
        return status;
      } catch (e) {
        if (!(e instanceof ApiFailure && e.code === "busy")) throw e;
        if (tries > 10 && still()) error = describe(e);
        await new Promise((r) => setTimeout(r, 1000));
      }
    }
  }

  async function read(snapshot: string, preferred = "") {
    const mine = ++asked;
    found = null;
    except = [];
    moves = {};
    there = "keep";
    error = "";
    step = 0;
    busyPlace = false;
    if (demo) return void (found = demo);
    try {
      let status: CloudStatus;
      do {
        const next = await contents(snapshot, () => open && mine === asked);
        if (!next) return;
        status = next;
        while (status.job && !status.job.done) {
          await new Promise((r) => setTimeout(r, 1000));
          busyPlace = status.job.phase === "locked";
          if (!open || mine !== asked) return busyPlace ? void (await api.cloudBackup("cancel")) : undefined;
          status = await keepAsking(() => api.cloudBackup<CloudStatus>("status", { destinationId: from }));
        }
      } while (status.job?.action !== "contents");
      if (mine !== asked) return;
      if (status.job?.error) error = status.job.error;
      else {
        const result = status.job?.data as unknown as Contents;
        // Older file-only backups have no list of whole folders and apps.
        if (preferred && preferred !== result.snapshot && result.copies.some((c) => c.snapshot === preferred)) {
          void read(preferred);
          return;
        }
        found = { ...result, items: named(result.items) };
      }
    } catch (e) {
      if (mine === asked) error = describe(e);
    }
  }

  const list = $derived((found?.items ?? []).filter(able));
  const unable = $derived((found?.items ?? []).filter((i) => !able(i)));
  const asSource = (i: Found): Source => ({ id: i.id, name: nameOf(i), path: i.path!, writable: false, bytes: i.bytes });
  const chosen = $derived(list.filter((i) => !except.includes(i.id)));
  const destinations = $derived(places.filter(p => !p.disk));
  const options = $derived(homeOptions($backupHomes, destinations.map(p => p.name)));
  const pools = $derived(options.map(o => destinations.find(p => p.name === o.value)!));
  const label = (name: string) => options.find(o => o.value === name)?.label ?? homeLabel($backupHomes, name);
  const here = $derived(chosen.filter((i) => isHere(i, sources)));
  const left = $derived(here.filter((i) => onlyData(i, sources)));
  const running = $derived(here.filter((i) => isApp(i.id) && !left.includes(i)));
  const hereToo = $derived(here.filter((i) => !isApp(i.id)));
  const coming = $derived(chosen.filter((i) => !here.includes(i) || (there === "beside" && !isApp(i.id))));
  const gone = $derived([...new Set(coming.map((i) => poolOf(i.place!)))].filter((name) => !destinations.some((p) => p.name === name && !(p.smart && coming.some((i) => poolOf(i.place!) === name && invalid(i))))));
  const of = (pool: string) => coming.filter((i) => poolOf(i.place!) === pool);
  const request = $derived(wanted(chosen, sources, moves, there === "beside", places));
  const offered = $derived(pools.filter((p) => of(pool).some((i) => takes(p, i.id)) && !(p.smart && of(pool).some(invalid)) && !(p.apps && of(pool).some((i) => isFolder(i.id)))));
  const stay = $derived(coming.filter((i) => { const p = goesTo(i, places, moves); return p && !takes(p, i.id); }));
  const smart = $derived(request.flatMap((r) => {
    const i = coming.find((c) => c.id === r.id);
    const p = i && isFolder(i.id) ? goesTo(i, places, moves) : undefined;
    return i && p?.smart ? [{ i, people: i.smart?.people ?? [] }] : [];
  }));
  const invalid = (i: Found) => isFolder(i.id) && !smartName(i.place!, here.includes(i) && there === "beside" ? i.time : undefined);
  const opened = $derived(smart.filter(({ people }) => people.length && people.every((p) => p.here)));
  const closed = $derived(coming.filter((i) => /^(share|smart):/.test(i.id) && request.some((r) => r.id === i.id) && !opened.some((o) => o.i === i)));
  const absent = $derived([...new Set(smart.flatMap(({ people }) => people.filter((p) => !p.here).map((p) => p.name)))]);
  const apps = $derived(chosen.filter((i) => i.uses?.length && request.some((r) => r.id === i.id)));
  const need = $derived(sum(list.filter((i) => request.some((r) => r.id === i.id)).map(asSource)));
  const steps = $derived(["what", ...(hereToo.length ? ["there"] : []), ...gone.map((name) => `pool ${name}`), "start"]);
  const now = $derived(steps[Math.min(step, steps.length - 1)]);
  const pool = $derived(now.startsWith("pool ") ? now.slice(5) : "");
  const room = (p: LocalPlace, name: string) => {
    const all = [name, ...gone.filter((other) => other !== name && moves[other] === p.name)];
    const size = sum(all.flatMap(of).filter((i) => takes(p, i.id)).map(asSource));
    return size === null || size < p.free;
  };
  const names = (items: { id: string; name: string | null }[]) => new Intl.ListFormat(currentLocale()).format(items.map(nameOf));
  const who = (people: Person[]) => {
    const some = (key: string, which: Person[]) => (which.length ? t(key, { names: new Intl.ListFormat(currentLocale()).format(which.map((p) => p.name)) }) : "");
    return [some("bring-people-edit", people.filter((p) => p.edit)), some("bring-people-view", people.filter((p) => !p.edit))].filter(Boolean).join(" · ");
  };
  const date = (time: string) => new Date(time).toLocaleString(currentLocale(), { dateStyle: "long", timeStyle: "short" });
  const dated = (i: Found) => `${nameOf(i)}-${i.time!.slice(0, 10)}`;

  const title = $derived(
    now === "what" ? t("bring-what") : pool ? t("bring-where") : now === "there" ? t("bring-there", { count: hereToo.length }) : t("bring-start"),
  );
  const facts = $derived([
    ...(found ? [{ label: t("bring-from"), value: date(found.time) }] : []),
    ...(need === null || !request.length ? [] : [{ label: t("bring-amount"), value: bytes(need) }]),
    ...(pool ? [{ label: t("backups-place-pool", { name: label(pool) }), value: t("bring-pool-gone") }] : []),
  ]);

  async function start() {
    if (demo) return void (open = false);
    busy = true;
    error = "";
    try {
      await api.cloudBackup("bring", { destinationId: from, items: request, here: unable.filter((i) => isHere(i, sources)).map((i) => i.id) });
      open = false;
      onstarted();
    } catch (e) {
      error = describe(e);
    } finally {
      busy = false;
    }
  }
</script>

<Dialog bind:open icon={pool ? "database" : "rotate-ccw"} dismissible={!busy} {title} {facts}>
  <div class="stack">
    {#if error}<p class="alert" role="alert">{error}</p>{/if}
    {#if now === "what"}
      {#if dests.length > 1}
        <SelectField label={t("backups-restore-from")} bind:value={() => from, (id) => { from = id; void read(""); }} options={dests.map((d) => ({ value: d.id ?? "default", label: cloudTitle(d, $backupHomes) }))} />
      {/if}
      {#if !found}
        {#if !error}<p role="status">{busyPlace ? `${t("backups-place-busy")}. ${t("backups-place-busy-help")}` : t("bring-reading")}</p>{/if}
      {:else}
        {#if found.copies.length > 1}
          <SelectField label={t("bring-night")} bind:value={() => found!.snapshot, (id) => void read(id)} options={found.copies.map((c) => ({ value: c.snapshot, label: date(c.time) }))} />
        {/if}
        <WhatList bind:except sources={list.map(asSource)} stops={false} config={false} />
        <p class="fine">{t("bring-settings", { action: t("backups-restore-title") })}</p>
        {#if unable.length}<p class="fine">{t("bring-unable", { names: names(unable) })}</p>{/if}
      {/if}
    {:else if pool}
      <p>{t("bring-pool-held", { pool: label(pool), names: names(of(pool)) })}</p>
      {#if onopenpools}<div class="again"><Icon name="database" size={20} /><span><b>{t("bring-pool-again", { pool: label(pool) })}</b><small>{t("bring-pool-again-help")}</small></span><Button onclick={() => { open = false; onopenpools(); }}>{t("overview-next-step-pool-action")}</Button></div>{/if}
      {#if pools.some((p) => p.smart) && of(pool).some(invalid)}<p>{t("bring-smart-name")}</p>{/if}
      {#each offered as p (p.path)}
        <Choice bind:picked={() => moves[pool], (v) => (moves[pool] = v)} name="bring-pool" value={p.name} icon="database" title={t("bring-pool-other", { pool: label(p.name) })} text={t(room(p, pool) ? "bring-pool-free" : "backup-setup-small", { free: bytes(p.free) })} disabled={!room(p, pool)} />
      {/each}
      <Choice bind:picked={() => moves[pool], (v) => (moves[pool] = v)} name="bring-pool" value="" icon="clock" title={t("bring-pool-later")} text={t("bring-pool-later-help")} />
    {:else if now === "there"}
      <p>{t("bring-there-help", { names: names(hereToo) })}</p>
      <Choice bind:picked={there} name="bring-there" value="keep" icon="check" title={t("bring-keep")} text={t("bring-keep-help")} suggested />
      <Choice bind:picked={there} name="bring-there" value="beside" icon="copy" title={t("bring-beside")} text={t("bring-beside-help", { names: new Intl.ListFormat(currentLocale()).format(hereToo.map(dated)) })} />
      <p class="fine">{t("bring-nothing-replaced")}</p>
    {:else}
      {#if running.length}<p class="fine">{t("bring-apps-stay", { names: names(running) })}</p>{/if}
      {#if left.length}<p class="fine">{t("bring-apps-left", { names: names(left) })}</p>{/if}
      {#if coming.some((i) => invalid(i) && goesTo(i, places, moves)?.smart)}<p>{t("bring-smart-name")}</p>{/if}
      {#if request.length}
        <p>{t("bring-start-help")}</p>
        {#if request.some((r) => r.beside && r.id.startsWith("vm:"))}<p>{t("vm-backup-restore-identity")}</p>{/if}
        {#each coming.filter((item) => isFolder(item.id) && request.some((r) => r.id === item.id)) as i (i.id)}
          {@const destPool = goesTo(i, places, moves)}
          {#if destPool}<Protection item={i} pool={destPool} />{/if}
        {/each}
        {#if opened.length}
          <div class="uses">
            <b>{t("bring-people")}</b>
            <small>{t("bring-people-help")}</small>
            <ul class="people">
              {#each opened as { i, people } (i.id)}<li><b>{nameOf(i)}</b><small>{who(people)}</small></li>{/each}
            </ul>
          </div>
        {/if}
        {#if closed.length}<p>{t("bring-people-closed", { names: names(closed) })}{#if absent.length}<br />{t("bring-people-absent", { names: new Intl.ListFormat(currentLocale()).format(absent) })}{/if}</p>{/if}
        {#if apps.length}
          <div class="uses">
            <b>{t("bring-uses")}</b>
            <small>{t("bring-uses-help")}</small>
            {#each apps as app (app.id)}
              <details open={isWide(app)}>
                <summary>{nameOf(app)}<Icon name="chevron-down" size={16} /></summary>
                <ul>{#each app.uses! as use, n (n)}<li>{t(...useText(use, list))}</li>{/each}</ul>
                {#if isFull(app)}<p class="fine">{t("bring-use-full")}</p>{/if}
              </details>
            {/each}
          </div>
        {/if}
      {:else}
        <p>{t(stay.length ? "bring-nothing-fits" : left.length ? "bring-nothing-back" : "bring-nothing")}</p>
      {/if}
      {#if stay.length}<p>{t("bring-apps-wait", { names: names(stay) })}</p>{/if}
    {/if}
  </div>
  {#snippet actions()}
    {#if step}<Button disabled={busy} onclick={() => { error = ""; step -= 1; }}>{t("ui-cloud-back")}</Button>{:else}<Button onclick={() => (open = false)}>{t("ui-cloud-cancel")}</Button>{/if}
    {#if now === "start"}
      <Button variant="primary" disabled={busy || !request.length} onclick={start}>{t(apps.length ? "bring-allow" : "bring-back")}</Button>
    {:else}
      <Button variant="primary" invalid={now === "what" ? !chosen.length : !!pool && moves[pool] === undefined} onclick={() => { error = ""; step += 1; }}>{t("backup-setup-next")}</Button>
    {/if}
  {/snippet}
</Dialog>

<style>
  .stack { display: grid; gap: var(--enz-space-5); min-width: 0; }
  p { margin: 0; line-height: 1.5; }
  .fine { font-size: var(--enz-text-footnote); color: var(--enz-text-muted); }
  .alert { padding: 8px 12px; border-radius: var(--enz-radius-md); background: var(--enz-danger-soft); color: var(--enz-tone-error-fg); font-size: var(--enz-text-footnote); }
  .again { display: flex; align-items: center; gap: 14px; padding: 12px 14px; border: 1px solid var(--enz-border-strong); border-radius: var(--enz-shape-card); }
  .again span { flex: 1; display: grid; gap: 2px; min-width: 0; }
  .uses { display: grid; gap: 4px; min-width: 0; }
  details { margin-top: 6px; border: 1px solid var(--enz-border-strong); border-radius: var(--enz-shape-card); }
  summary { display: flex; align-items: center; justify-content: space-between; min-height: 44px; padding: 0 14px; cursor: pointer; list-style: none; overflow-wrap: anywhere; }
  summary::-webkit-details-marker { display: none; }
  details[open] summary :global(.icon) { transform: rotate(180deg); }
  ul { display: grid; gap: 4px; margin: 0; padding: 0 14px 12px 32px; overflow-wrap: anywhere; }
  .people { gap: 10px; padding: 8px 0 0; list-style: none; }
  .people li { display: grid; gap: 2px; }
  details .fine { padding: 0 14px 12px; }
  b { color: var(--enz-text); }
  small { color: var(--enz-text-muted); font-size: var(--enz-text-footnote); }
</style>
