<script lang="ts">
  // Backups in three steps: where they go, what is saved, and the key.
  import { untrack } from "svelte";
  import { api } from "../api/client";
  import { describe } from "../errors";
  import { bytes } from "../format";
  import { currentLocale, t } from "../i18n";
  import type { Source } from "../settings/cloudRestore";
  import { Badge, Button, Dialog, Icon, TextField, showToast } from "../ui";
  import InternetPlace, { internetReady, newInternet, type Internet } from "./InternetPlace.svelte";
  import { sourceName, type CloudStatus } from "./model";

  type Place = { path: string; name: string; disk: boolean; total: number; free: number };
  let {
    open = $bindable(false),
    internet: startOnline = false,
    adding = false,
    sources,
    failed = false,
    onchanged,
  }: {
    open?: boolean;
    /** Start with storage on the internet chosen. */
    internet?: boolean;
    /** Another place beside the ones there are. */
    adding?: boolean;
    sources: Source[];
    failed?: boolean;
    onchanged: () => void;
  } = $props();

  let step = $state(0);
  let places = $state<Place[] | null>(null);
  let picked = $state("");
  let online = $state<Internet>(newInternet());
  let except = $state<string[]>([]);
  let unfolded = $state("");
  let password = $state(""), key = $state(""), shown = $state(false);
  /** Places this key does not open. */
  let others = $state<string[]>([]);
  /** Set once the place turned out to hold a backup already. */
  let occupied = $state(false), oldKey = $state("");
  let busy = $state(false), error = $state("");

  $effect(() => {
    if (!open) return;
    untrack(() => {
      step = 0;
      places = null;
      picked = startOnline ? "internet" : "";
      online = newInternet();
      except = [];
      unfolded = password = key = oldKey = error = "";
      shown = occupied = busy = false;
      api.cloudBackup<Place[]>("places")
        .then((found) => (places = found))
        .catch((e) => {
          places = [];
          error = describe(e);
        });
    });
  });

  const has = (kinds: string[]) => sources.filter((s) => kinds.includes(s.id.split(":")[0]));
  const groups = $derived([
    { id: "folders", icon: "folder", items: has(["share", "smart", "folder"]) },
    { id: "apps", icon: "package", items: has(["app", "custom"]) },
    { id: "vms", icon: "monitor", items: has(["vm"]) },
  ].filter((g) => g.items.length));
  const saved = $derived(sources.filter((s) => !except.includes(s.id)));
  // Only ZFS says what a folder holds. A sum without the rest would mislead.
  const sum = (items: Source[]) => (items.length && items.every((s) => s.bytes != null) ? items.reduce((n, s) => n + s.bytes!, 0) : null);
  const need = $derived(sum(saved));

  const fits = (place: Place) => need === null || need < place.free;
  const disks = $derived((places ?? []).filter((p) => p.disk));
  const pools = $derived((places ?? []).filter((p) => !p.disk));
  const chosen = $derived(picked || (places?.find((p) => p.disk && fits(p))?.path ?? ""));
  const place = $derived(places?.find((p) => p.path === chosen));
  const poolText = (p: Place) =>
    t(!fits(p) ? "backup-setup-small" : saved.some((s) => s.path.startsWith(`${p.path}/`)) ? "backup-setup-pool-same" : "backup-setup-pool-free", { free: bytes(p.free) });
  const title = (p: Place) => t(p.disk ? "backup-setup-disk" : "backup-setup-pool", { name: p.name });
  const placeTitle = $derived(place ? title(place) : t("backup-setup-internet"));

  const facts = $derived([
    ...(step ? [{ label: t("backup-setup-where"), value: placeTitle }] : need === null ? [] : [{ label: t("backup-setup-amount"), value: bytes(need) }]),
    { label: t("backup-setup-when"), value: t("backup-setup-nightly", { time: new Date(2000, 0, 1, 3).toLocaleTimeString(currentLocale(), { timeStyle: "short" }) }) },
    ...(step === 2
      ? [{ label: t("backup-setup-what"), value: (except.length ? t("backup-setup-part") : t("backup-setup-all")) + (need === null ? "" : `, ${bytes(need)}`) }]
      : []),
  ]);
  const ready = $derived(step === 0 ? (place ? fits(place) : chosen === "internet" && internetReady(online)) : saved.length > 0 || !except.includes("config"));

  function toggle(ids: string[], on: boolean) {
    except = on ? except.filter((id) => !ids.includes(id)) : [...new Set([...except, ...ids])];
  }

  async function showKey() {
    busy = true;
    error = "";
    try {
      ({ key, others = [] } = await api.cloudBackup<{ key: string; others?: string[] }>("key", { currentPassword: password }));
    } catch (e) {
      error = describe(e);
    } finally {
      busy = false;
    }
  }
  function download() {
    const link = document.createElement("a");
    link.href = URL.createObjectURL(new Blob([`${t("backup-setup-file")}\n\n${key}\n`], { type: "text/plain" }));
    link.download = "enzimos-backup-key.txt";
    link.click();
    setTimeout(() => URL.revokeObjectURL(link.href), 1000);
  }
  async function copy() {
    try {
      await navigator.clipboard.writeText(key);
      showToast("success", t("backup-setup-copied"));
    } catch {
      shown = true;
    }
  }

  async function finish() {
    const where = place ? { kind: "local", endpoint: `${place.path}/server-backup`, region: "", access: "", secret: "", hostKey: "" } : { ...online, endpoint: online.endpoint.trim(), access: online.access.trim() };
    busy = true;
    error = "";
    try {
      let status = await api.cloudBackup<CloudStatus>(occupied ? "connect" : "init", {
        ...(adding ? { addDestination: true } : {}),
        ...(occupied ? {} : { ownKey: true }),
        oauthTokenId: place ? undefined : online.oauthTokenId || undefined,
        currentPassword: password,
        plan: { ...where, password: occupied ? oldKey.trim() : "", all: true, except, limit: 0, hour: 3 },
      });
      const id = status.id;
      while (status.job && !status.job.done) {
        await new Promise((r) => setTimeout(r, 1000));
        if (!open) return;
        status = await api.cloudBackup<CloudStatus>("status", { destinationId: id });
      }
      if (status.job?.occupied) {
        occupied = true;
        return;
      }
      if (status.job?.error) {
        error = status.job.error;
        return;
      }
      showToast("success", t(occupied ? "backup-setup-opened" : "backup-setup-started"));
      open = false;
      onchanged();
    } catch (e) {
      error = describe(e);
    } finally {
      busy = false;
    }
  }
  const back = () => {
    error = "";
    occupied = false;
    step -= 1;
  };
</script>

{#snippet choice(id: string, icon: string, name: string, text: string, suggested = false, disabled = false)}
  <label class="choice" class:chosen={chosen === id} class:disabled>
    <Icon name={icon} size={20} />
    <span class="text"><b>{name}</b><small>{text}</small></span>
    {#if suggested}<Badge tone="accent">{t("backup-setup-suggested")}</Badge>{/if}
    <input type="radio" name="backup-place" value={id} {disabled} checked={chosen === id} onchange={() => (picked = id)} />
  </label>
{/snippet}

<Dialog
  bind:open
  icon="shield"
  dismissible={!busy}
  title={[t("backup-setup-where-title"), t("backup-setup-what-title"), occupied ? t("backup-setup-occupied-title") : t("backup-setup-key-title")][step]}
  steps={[t("backup-setup-where"), t("backup-setup-what"), t("backup-setup-key")]}
  {step}
  {facts}
>
  <div class="stack">
    {#if error}<p class="alert" role="alert">{error}</p>{/if}
    {#if step === 0}
      {#each disks as disk (disk.path)}
        {@render choice(disk.path, "usb", title(disk), fits(disk) ? t("backup-setup-disk-free", { free: bytes(disk.free) }) : t("backup-setup-small", { free: bytes(disk.free) }), disk === disks.find(fits), !fits(disk))}
      {:else}
        {#if places}{@render choice("none", "usb", t("backup-setup-no-disk"), t("backup-setup-no-disk-help"), false, true)}{/if}
      {/each}
      {@render choice("internet", "globe", t("backup-setup-internet"), t("backup-setup-internet-help"))}
      {#if chosen === "internet"}<InternetPlace bind:value={online} />{/if}
      {#if pools.length > 1}
        {#each pools as pool (pool.path)}
          {@render choice(pool.path, "database", title(pool), poolText(pool), false, !fits(pool))}
        {/each}
      {/if}
    {:else if step === 1}
      {#if failed}<p class="alert" role="alert">{t("ui-cloud-sources-failed")}</p>{/if}
      {#each groups as g (g.id)}
        {@const ids = g.items.map((s) => s.id)}
        {@const on = ids.filter((id) => !except.includes(id)).length}
        {@const size = sum(g.items.filter((s) => !except.includes(s.id)))}
        <div class="what">
          <label>
            <input type="checkbox" checked={on === ids.length} indeterminate={on > 0 && on < ids.length} onchange={(e) => toggle(ids, e.currentTarget.checked)} />
            <Icon name={g.icon} size={18} />
            <span class="text"><b>{t(`backup-setup-${g.id}`, { count: ids.length })}</b><small>{g.id === "apps" ? t("backup-setup-apps-help") : g.items.map(sourceName).join(", ")}</small></span>
          </label>
          {#if size !== null}<small>{bytes(size)}</small>{/if}
          <button type="button" class="fold" aria-expanded={unfolded === g.id} aria-label={t("backup-setup-choose", { group: t(`backup-setup-${g.id}`, { count: ids.length }) })} onclick={() => (unfolded = unfolded === g.id ? "" : g.id)}><Icon name="chevron-down" size={14} /></button>
        </div>
        {#if unfolded === g.id}
          <div class="items">
            {#each g.items as s (s.id)}
              <label><input type="checkbox" checked={!except.includes(s.id)} onchange={(e) => toggle([s.id], e.currentTarget.checked)} /><span class="text">{sourceName(s)}</span>{#if s.bytes != null}<small>{bytes(s.bytes)}</small>{/if}</label>
            {/each}
          </div>
        {/if}
      {/each}
      <div class="what">
        <label>
          <input type="checkbox" checked={!except.includes("config")} onchange={(e) => toggle(["config"], e.currentTarget.checked)} />
          <Icon name="settings" size={18} />
          <span class="text"><b>{t("backup-setup-settings")}</b><small>{t("backup-setup-settings-help")}</small></span>
        </label>
      </div>
      <p class="fine">{t("backup-setup-kept")}</p>
    {:else if occupied}
      <p>{t("backup-setup-occupied")}</p>
      <TextField label={t("backup-setup-key")} autocomplete="off" bind:value={oldKey} />
    {:else if !key}
      <p>{t("backup-setup-key-help")}</p>
      <form onsubmit={(e) => { e.preventDefault(); if (password && !busy) void showKey(); }}>
        <TextField label={t("ui-cloud-current-password")} type="password" autocomplete="current-password" hint={t("backup-setup-password-help")} bind:value={password} />
      </form>
    {:else}
      <p>{t("backup-setup-key-help")}</p>
      <div class="key">
        <code>{#each key.split("-") as part, i (i)}<span>{shown ? part : "••••••••"}</span>{/each}</code>
        <Button icon={shown ? "eye-off" : "eye"} onclick={() => (shown = !shown)}>{t(shown ? "backup-setup-hide" : "backup-setup-show")}</Button>
      </div>
      <div class="two"><Button icon="download" onclick={download}>{t("backup-setup-save")}</Button><Button icon="copy" onclick={copy}>{t("backup-setup-copy")}</Button></div>
      <p class="fine">{t("backup-setup-key-keep")}</p>
      {#if others.length}<p class="fine">{t("backup-setup-key-others", { names: others.join(", ") })}</p>{/if}
    {/if}
  </div>

  {#snippet actions()}
    {#if step}<Button disabled={busy} onclick={back}>{t("ui-cloud-back")}</Button>{:else}<Button onclick={() => (open = false)}>{t("ui-cloud-cancel")}</Button>{/if}
    {#if step < 2}
      <Button variant="primary" disabled={!ready} onclick={() => { error = ""; step += 1; }}>{t("backup-setup-next")}</Button>
    {:else if occupied}
      <Button variant="primary" disabled={busy || !oldKey.trim()} onclick={finish}>{t("backup-setup-open")}</Button>
    {:else if !key}
      <Button variant="primary" disabled={busy || !password} onclick={showKey}>{t("backup-setup-next")}</Button>
    {:else}
      <Button variant="primary" disabled={busy} onclick={finish}>{t("backup-setup-start")}</Button>
    {/if}
  {/snippet}
</Dialog>

<style>
  .stack { display: grid; gap: var(--enz-space-5); min-width: 0; }
  p { margin: 0; line-height: 1.5; }
  .fine { font-size: var(--enz-text-footnote); color: var(--enz-text-muted); }
  .alert { padding: 8px 12px; border-radius: var(--enz-radius-md); background: var(--enz-danger-soft); color: var(--enz-tone-error-fg); font-size: var(--enz-text-footnote); }
  .choice { display: flex; align-items: center; gap: 14px; padding: 12px 14px; border: 1px solid var(--enz-border-strong); border-radius: var(--enz-shape-card); cursor: pointer; }
  .choice.chosen { border-color: var(--enz-accent); box-shadow: 0 0 0 1px var(--enz-accent); }
  .choice.disabled { opacity: 0.55; cursor: default; }
  .choice:focus-within:has(:focus-visible) { outline: 2px solid var(--enz-focus-ring); outline-offset: 2px; }
  .choice input { width: 16px; height: 16px; margin: 0; accent-color: var(--enz-accent); }
  .text { flex: 1; display: grid; gap: 2px; min-width: 0; overflow-wrap: anywhere; }
  b { color: var(--enz-text); }
  small { color: var(--enz-text-muted); font-size: var(--enz-text-footnote); }
  .what { display: flex; align-items: center; gap: 12px; padding-bottom: var(--enz-space-5); border-bottom: 1px solid var(--enz-border); }
  .what label { flex: 1; display: flex; align-items: center; gap: 12px; min-width: 0; cursor: pointer; }
  .items { display: grid; gap: 10px; padding-left: 28px; }
  .items label { display: flex; align-items: center; gap: 10px; cursor: pointer; }
  .fold { display: grid; place-items: center; width: 28px; height: 28px; padding: 0; border: 0; border-radius: 50%; background: none; color: inherit; cursor: pointer; }
  .fold:hover { background: var(--enz-surface-hover); }
  .fold[aria-expanded="true"] :global(svg) { rotate: 180deg; }
  .key { display: flex; flex-wrap: wrap; align-items: center; justify-content: space-between; gap: 12px; padding: 12px 14px; border-radius: var(--enz-shape-card); background: var(--enz-background); }
  .key code { display: flex; flex-wrap: wrap; gap: 4px 12px; font-family: var(--enz-font-mono); font-size: var(--enz-text-body); }
  .two { display: flex; flex-wrap: wrap; gap: 8px; }
</style>
