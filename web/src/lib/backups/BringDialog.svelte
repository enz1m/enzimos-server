<script lang="ts">
  // Whole folders, apps and virtual machines from a backup: what, where to, and
  // what happens to things that are here already.
  import { untrack } from "svelte";
  import { api, keepAsking } from "../api/client";
  import { describe } from "../errors";
  import { bytes } from "../format";
  import { currentLocale, t } from "../i18n";
  import type { Source } from "../settings/cloudRestore";
  import { Button, Dialog, Icon, SelectField } from "../ui";
  import { able, isApp, isFull, isHere, isWide, nameOf, poolOf, useText, wanted, type Contents, type Found } from "./bring";
  import Choice from "./Choice.svelte";
  import type { CloudStatus } from "./model";
  import { cloudTitle } from "./names";
  import type { LocalPlace } from "./overview";
  import WhatList, { sum } from "./WhatList.svelte";

  let {
    open = $bindable(false),
    dests,
    sources,
    places,
    demo,
    onopenpools,
    onstarted,
  }: {
    open?: boolean;
    /** The places with a backup that are connected. */
    dests: CloudStatus[];
    /** What is on this server now. */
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
      from = dests[0]?.id ?? "default";
      void read("");
    });
  });

  async function read(snapshot: string) {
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
        status = await api.cloudBackup<CloudStatus>("contents", { destinationId: from, snapshot });
        while (status.job && !status.job.done) {
          await new Promise((r) => setTimeout(r, 1000));
          busyPlace = status.job.phase === "locked";
          if (!open || mine !== asked) return busyPlace ? void (await api.cloudBackup("cancel")) : undefined;
          status = await keepAsking(() => api.cloudBackup<CloudStatus>("status", { destinationId: from }));
        }
        // Another job began before the list was fetched.
      } while (status.job?.action !== "contents");
      if (mine !== asked) return;
      if (status.job?.error) error = status.job.error;
      else found = status.job?.data as unknown as Contents;
    } catch (e) {
      if (mine === asked) error = describe(e);
    }
  }

  const list = $derived((found?.items ?? []).filter(able));
  const unable = $derived((found?.items ?? []).filter((i) => !able(i)));
  const asSource = (i: Found): Source => ({ id: i.id, name: nameOf(i), path: i.path!, writable: false, bytes: i.bytes });
  const chosen = $derived(list.filter((i) => !except.includes(i.id)));
  const pools = $derived(places.filter((p) => !p.disk));
  const here = $derived(chosen.filter((i) => isHere(i, sources)));
  const hereToo = $derived(here.filter((i) => !isApp(i.id)));
  // What is put beside something needs its pool as well.
  const coming = $derived(chosen.filter((i) => !here.includes(i) || (there === "beside" && !isApp(i.id))));
  const gone = $derived([...new Set(coming.map((i) => poolOf(i.place!)))].filter((name) => !pools.some((p) => p.name === name)));
  const of = (pool: string) => coming.filter((i) => poolOf(i.place!) === pool);
  const request = $derived(wanted(chosen, sources, moves, there === "beside"));
  const apps = $derived(chosen.filter((i) => i.uses?.length && request.some((r) => r.id === i.id)));
  const need = $derived(sum(list.filter((i) => request.some((r) => r.id === i.id)).map(asSource)));
  // The question about what is here, then one for each pool that is gone.
  const steps = $derived(["what", ...(hereToo.length ? ["there"] : []), ...gone.map((name) => `pool ${name}`), "start"]);
  const now = $derived(steps[Math.min(step, steps.length - 1)]);
  const pool = $derived(now.startsWith("pool ") ? now.slice(5) : "");
  const room = (p: LocalPlace, name: string) => {
    // Things of another pool may go there too.
    const all = [name, ...gone.filter((other) => other !== name && moves[other] === p.name)];
    const size = sum(all.flatMap(of).map(asSource));
    return size === null || size < p.free;
  };
  const names = (items: { id: string; name: string | null }[]) => new Intl.ListFormat(currentLocale()).format(items.map(nameOf));
  const date = (time: string) => new Date(time).toLocaleString(currentLocale(), { dateStyle: "long", timeStyle: "short" });
  const dated = (i: Found) => `${nameOf(i)}-${i.time!.slice(0, 10)}`;

  const title = $derived(
    now === "what" ? t("bring-what") : pool ? t("bring-where") : now === "there" ? t("bring-there", { count: hereToo.length }) : t("bring-start"),
  );
  const facts = $derived([
    ...(found ? [{ label: t("bring-from"), value: date(found.time) }] : []),
    ...(need === null || !request.length ? [] : [{ label: t("bring-amount"), value: bytes(need) }]),
    ...(pool ? [{ label: t("backups-place-pool", { name: pool }), value: t("bring-pool-gone") }] : []),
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
        <SelectField label={t("backups-restore-from")} bind:value={() => from, (id) => { from = id; void read(""); }} options={dests.map((d) => ({ value: d.id ?? "default", label: cloudTitle(d) }))} />
      {/if}
      {#if !found}
        {#if !error}<p role="status">{busyPlace ? `${t("backups-place-busy")}. ${t("backups-place-busy-help")}` : t("bring-reading")}</p>{/if}
      {:else}
        {#if found.copies.length > 1}
          <SelectField label={t("bring-night")} bind:value={() => found!.snapshot, (id) => void read(id)} options={found.copies.map((c) => ({ value: c.snapshot, label: date(c.time) }))} />
        {/if}
        <WhatList bind:except sources={list.map(asSource)} stops={false} config={false} />
        {#if chosen.some((i) => i.id.startsWith("smart:"))}<p class="fine">{t("bring-smart-ordinary")}</p>{/if}
        <p class="fine">{t("bring-settings", { action: t("backups-restore-title") })}</p>
        {#if unable.length}<p class="fine">{t("bring-unable", { names: names(unable) })}</p>{/if}
      {/if}
    {:else if pool}
      <p>{t("bring-pool-held", { pool, names: names(of(pool)) })}</p>
      {#if onopenpools}<div class="again"><Icon name="database" size={20} /><span><b>{t("bring-pool-again", { pool })}</b><small>{t("bring-pool-again-help")}</small></span><Button onclick={() => { open = false; onopenpools(); }}>{t("overview-next-step-pool-action")}</Button></div>{/if}
      {#each pools as p (p.path)}
        <Choice bind:picked={() => moves[pool], (v) => (moves[pool] = v)} name="bring-pool" value={p.name} icon="database" title={t("bring-pool-other", { pool: p.name })} text={t(room(p, pool) ? "bring-pool-free" : "backup-setup-small", { free: bytes(p.free) })} disabled={!room(p, pool)} />
      {/each}
      <Choice bind:picked={() => moves[pool], (v) => (moves[pool] = v)} name="bring-pool" value="" icon="clock" title={t("bring-pool-later")} text={t("bring-pool-later-help")} />
    {:else if now === "there"}
      <p>{t("bring-there-help", { names: names(hereToo) })}</p>
      <Choice bind:picked={there} name="bring-there" value="keep" icon="check" title={t("bring-keep")} text={t("bring-keep-help")} suggested />
      <Choice bind:picked={there} name="bring-there" value="beside" icon="copy" title={t("bring-beside")} text={t("bring-beside-help", { names: new Intl.ListFormat(currentLocale()).format(hereToo.map(dated)) })} />
      <p class="fine">{t("bring-nothing-replaced")}</p>
    {:else}
      {#if here.some((i) => isApp(i.id))}<p class="fine">{t("bring-apps-stay", { names: names(here.filter((i) => isApp(i.id))) })}</p>{/if}
      {#if request.length}
        <p>{t("bring-start-help")}</p>
        {#if apps.length}
          <div class="uses">
            <b>{t("bring-uses")}</b>
            <small>{t("bring-uses-help")}</small>
            {#each apps as app (app.id)}
              <details open={isWide(app)}>
                <summary>{nameOf(app)}<Icon name="chevron-down" size={16} /></summary>
                <ul>{#each app.uses! as use, n (n)}<li>{t(...useText(use))}</li>{/each}</ul>
                {#if isFull(app)}<p class="fine">{t("bring-use-full")}</p>{/if}
              </details>
            {/each}
          </div>
        {/if}
      {:else}
        <p>{t("bring-nothing")}</p>
      {/if}
    {/if}
  </div>
  {#snippet actions()}
    {#if step}<Button disabled={busy} onclick={() => { error = ""; step -= 1; }}>{t("ui-cloud-back")}</Button>{:else}<Button onclick={() => (open = false)}>{t("ui-cloud-cancel")}</Button>{/if}
    {#if now === "start"}
      <Button variant="primary" disabled={busy || !request.length} onclick={start}>{t(apps.length ? "bring-allow" : "bring-back")}</Button>
    {:else}
      <Button variant="primary" disabled={now === "what" ? !chosen.length : !!pool && moves[pool] === undefined} onclick={() => { error = ""; step += 1; }}>{t("backup-setup-next")}</Button>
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
  details .fine { padding: 0 14px 12px; }
  b { color: var(--enz-text); }
  small { color: var(--enz-text-muted); font-size: var(--enz-text-footnote); }
</style>
