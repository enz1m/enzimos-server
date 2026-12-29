<script lang="ts">
  import { validate } from "../ui/validation";
  // Backups in three steps: where they go, what is saved, and the key.
  import { untrack } from "svelte";
  import { api, keepAsking } from "../api/client";
  import { describe } from "../errors";
  import { bytes } from "../format";
  import { currentLocale, t } from "../i18n";
  import type { Source } from "../settings/cloudRestore";
  import { Button, Dialog, TextField, showToast } from "../ui";
  import { backupHomes, homeOptions, homeLabel } from "../storage/homes";
  import Choice from "./Choice.svelte";
  import InternetPlace, { internetReady, newInternet, type Internet } from "./InternetPlace.svelte";
  import type { CloudStatus } from "./model";
  import WhatList, { sum } from "./WhatList.svelte";

  type Place = { path: string; name: string; disk: boolean; total: number; free: number; smart?: object };
  let {
    open = $bindable(false),
    internet: startOnline = false,
    adding = false,
    sources,
    failed = false,
    onchanged,
  }: {
    open?: boolean;
    internet?: boolean;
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
  let password = $state(""), key = $state(""), shown = $state(false);
  /** Places this key does not open. */
  let others = $state<string[]>([]);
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
      password = key = oldKey = error = "";
      shown = occupied = busy = false;
      api.cloudBackup<Place[]>("places")
        .then((found) => (places = found))
        .catch((e) => {
          places = [];
          error = describe(e);
        });
    });
  });

  const saved = $derived(sources.filter((s) => !except.includes(s.id)));
  const need = $derived(sum(saved));

  const fits = (place: Place) => need === null || need < place.free;
  const disks = $derived((places ?? []).filter((p) => p.disk));
  const destinations = $derived((places ?? []).filter(p => !p.disk && !p.smart));
  const options = $derived(homeOptions($backupHomes, destinations.map(p => p.name)));
  const pools = $derived(options.map(o => destinations.find(p => p.name === o.value)!));
  const chosen = $derived(picked || (places?.find((p) => p.disk && fits(p))?.path ?? ""));
  const place = $derived(places?.find((p) => p.path === chosen));
  const poolText = (p: Place) =>
    t(!fits(p) ? "backup-setup-small" : saved.some((s) => homeLabel($backupHomes, s.path.replace(/^\/srv\/pools\//, "")).startsWith(homeLabel($backupHomes, p.name) + "/")) ? "backup-setup-pool-same" : "backup-setup-pool-free", { free: bytes(p.free) });
  const title = (p: Place) => t(p.disk ? "backup-setup-disk" : "backup-setup-pool", { name: p.disk ? p.name : options.find(o => o.value === p.name)?.label ?? homeLabel($backupHomes, p.name) });
  const placeTitle = $derived(place ? title(place) : t("backup-setup-internet"));

  const facts = $derived([
    ...(step ? [{ label: t("backup-setup-where"), value: placeTitle }] : need === null ? [] : [{ label: t("backup-setup-amount"), value: bytes(need) }]),
    { label: t("backup-setup-when"), value: t("backup-setup-nightly", { time: new Date(2000, 0, 1, 3).toLocaleTimeString(currentLocale(), { timeStyle: "short" }) }) },
    ...(step === 2
      ? [{ label: t("backup-setup-what"), value: (except.length ? t("backup-setup-part") : t("backup-setup-all")) + (need === null ? "" : `, ${bytes(need)}`) }]
      : []),
  ]);
  const ready = $derived(step === 0 ? (place ? fits(place) : chosen === "internet" && internetReady(online)) : saved.length > 0 || !except.includes("config"));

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
        status = await keepAsking(() => api.cloudBackup<CloudStatus>("status", { destinationId: id }));
      }
      if (!status.job) {
        error = t("error-change-unknown");
        return;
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

{#snippet choice(id: string, icon: string, title: string, text: string, suggested = false, disabled = false)}
  <Choice bind:picked={() => chosen, (v) => (picked = v)} name="backup-place" value={id} {icon} {title} {text} {suggested} {disabled} />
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
      {#if destinations.length > 1}
        {#each pools as pool (pool.path)}
          {@render choice(pool.path, "database", title(pool), poolText(pool), false, !fits(pool))}
        {/each}
      {/if}
    {:else if step === 1}
      <WhatList bind:except {sources} {failed} />
      <p class="fine">{t("backup-setup-kept")}</p>
    {:else if occupied}
      <p>{t("backup-setup-occupied")}</p>
      <TextField label={t("backup-setup-key")} autocomplete="off" bind:value={oldKey} />
    {:else if !key}
      <p>{t("backup-setup-key-help")}</p>
      <form use:validate={() => !password} onsubmit={(e) => { e.preventDefault(); if (password && !busy) void showKey(); }}>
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
      <Button variant="primary" invalid={!ready && (step ? t("form-backup-what") : chosen === "internet" ? true : t("form-backup-where"))} onclick={() => { error = ""; step += 1; }}>{t("backup-setup-next")}</Button>
    {:else if occupied}
      <Button variant="primary" disabled={busy} invalid={!oldKey.trim()} onclick={finish}>{t("backup-setup-open")}</Button>
    {:else if !key}
      <Button variant="primary" disabled={busy} invalid={!password} onclick={showKey}>{t("backup-setup-next")}</Button>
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
  .key { display: flex; flex-wrap: wrap; align-items: center; justify-content: space-between; gap: 12px; padding: 12px 14px; border-radius: var(--enz-shape-card); background: var(--enz-background); }
  .key code { display: flex; flex-wrap: wrap; gap: 4px 12px; font-family: var(--enz-font-mono); font-size: var(--enz-text-body); }
  .two { display: flex; flex-wrap: wrap; gap: 8px; }
</style>
