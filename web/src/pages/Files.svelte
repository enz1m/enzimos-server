<script lang="ts">
  import { validate } from "../lib/ui/validation";
  // The file browser: the shares this person may open, their folders and
  // files, uploads, and getting files back from snapshots. The server checks
  // every step against the person's access to the share.
  import { onDestroy, onMount, untrack } from "svelte";
  import { ApiFailure, api as serverApi, files as liveFiles, keepAsking, type DeletedFile, type FileEntry, type FileListing, type FileShare, type FileSnapshot } from "../lib/api/client";
  import RestoreFolder from "../lib/files/RestoreFolder.svelte";
  import { matchingEntries, selection, tooLarge } from "../lib/files/filter";
  import { shareTitle } from "../lib/files/names";
  import { dropped, picked, transfer, type UploadItem } from "../lib/files/transfers";
  import { describe } from "../lib/errors";
  import { askBeforeLeaving, holdTab } from "../lib/leaving.svelte";
  import { bytes, relativeTime } from "../lib/format";
  import { dateLocale, t } from "../lib/i18n";
  import { Button, Dialog, Icon, PageHeader, Row, Section, SearchField, Select, TextField, showToast } from "../lib/ui";

  type FilesApi = typeof liveFiles;
  let { api = liveFiles, preview: initialPreview, initialShare, initialSnapshot }: { api?: FilesApi; preview?: string; initialShare?: string; initialSnapshot?: FileSnapshot } = $props();

  let shares = $state<FileShare[] | null>(null);
  let share = $state("");
  let path = $state("");
  let snapshot = $state<FileSnapshot | null>(null);
  let listing = $state<FileListing | null>(null);
  let query = $state("");
  const visible = $derived(matchingEntries(listing?.entries ?? [], query));
  let selected = $state<string[]>([]);
  let selecting = $state(false);
  let selectionId = 0;
  let complete = $state(false);
  const chosen = $derived(new Set(selected));
  const tooMany = $derived(selected.length > 10_000);
  function clearSelection() {
    selectionId++;
    selecting = complete = false;
    selected = [];
  }
  async function selectAll() {
    const page = listing;
    if (!page || selecting) return;
    if (allSelected) return clearSelection();
    clearSelection();
    const id = selectionId;
    selecting = true;
    try {
      const names = await selection(page, query, (cursor) => api.list(share, path, snapshot?.name, cursor), () => id === selectionId);
      if (id !== selectionId || !names) return;
      selected = names;
      complete = true;
    } catch (e) {
      if (id === selectionId) showToast("error", t("files-selection-failed"), describe(e));
    } finally {
      if (id === selectionId) selecting = false;
    }
  }
  let error = $state("");
  const current = $derived(shares?.find((s) => s.name === share));
  const shareLabel = (s: FileShare | undefined, fallback = "") => (s && shareTitle(s, shares ?? [])) || fallback;
  const writable = $derived(!!listing?.writable && !snapshot);
  const crumbs = $derived(path ? path.split("/") : []);
  let binOpen = $state(false);
  let removed = $state<DeletedFile[]>();
  let binError = $state("");
  let undo = $state<{ share: string; ids: string[] }>();
  let purge = $state<DeletedFile>();
  let purgeOpen = $state(false);
  let versions = $state<string[]>();
  let unavailable = $state(false);
  async function showDeleted() {
    clearSelection();
    const target = share;
    binOpen = true;
    removed = undefined;
    binError = "";
    try {
      const result = await api.deleted(target);
      if (target === share) removed = result.sort((a,b) => b.deletedAt - a.deletedAt);
    } catch (e) {
      if (target === share) binError = describe(e);
    }
  }

  async function recover(ids: string[], erase = false) {
    if (busy) return;
    busy = true;
    const target = share;
    try {
      if (erase) await api.purge(target, ids);
      else await api.undelete(target, ids);
      if (target !== share) return;
      if (undo?.ids.some(id => ids.includes(id))) undo = undefined;
      purgeOpen = false;
      removed = removed?.filter(item => !ids.includes(item.id));
      if (!binOpen) await load();
    } catch (e) {
      purgeOpen = false;
      showToast("error", t("files-recent"), describe(e));
      if (binOpen && target === share) await showDeleted();
    } finally { busy = false; }
  }

  async function discardSelection() {
    const target = share;
    const names = [...selected];
    const paths = names.map(n => join(path, n));
    if (tooLarge({paths})) {
      showToast("error", t("files-delete"), t("files-selection-bytes"));
      return;
    }
    busy = true;
    const request = generation;
    try {
      const { ids, remaining, error: refusal } = await api.trash(target, paths);
      if (target === share && ids.length) undo = { share: target, ids };
      if (request !== generation) return;
      await load();
      if (generation !== request + 1 || !listing || !refusal) return;
      if (remaining?.length && (refusal === "folder-full" || refusal === "trash-unavailable")) {
        selected = remaining.map(([item]) => item.slice(item.lastIndexOf("/") + 1));
        versions = remaining.map(([, version]) => version);
        unavailable = refusal === "trash-unavailable";
        change = "delete";
        changeError = "";
        changeOpen = true;
      } else {
        showToast("error", t("files-delete"), describe(new ApiFailure(409, refusal, "")));
      }
    } catch (e) {
      showToast("error", t("files-delete"), describe(e));
      if (request === generation) await load();
    } finally { busy = false; }
  }
  function onKeyDown(e: KeyboardEvent) {
    if (binOpen || busy || !writable || !selected.length || changeOpen || previewOpen || snapshotsOpen) return;
    if ((e.target as HTMLElement | null)?.closest('input:not([type="checkbox"]), textarea, select')) return;
    if (e.key === "Delete") {
      e.preventDefault();
      start("delete");
    } else if (e.key === "F2" && selected.length === 1) {
      e.preventDefault();
      start("rename");
    }
  }
  function actOnPreview(next: Change) {
    if (!previewing) return;
    clearSelection();
    selected = [previewing.name];
    previewOpen = false;
    start(next);
  }
  const join = (...parts: string[]) => parts.filter(Boolean).join("/");

  let sharesError = $state("");
  let sharesRetry: ReturnType<typeof setTimeout> | undefined;
  async function loadShares() {
    clearTimeout(sharesRetry);
    try {
      const found = await api.shares();
      sharesError = "";
      if (gone) return;
      shares = initialShare ? found.filter((s) => s.name === initialShare) : found;
      if (!shares.length) return;
      if (initialShare) {
        share = initialShare;
        snapshot = initialSnapshot ?? null;
        await load();
      } else open(shares[0].name, "");
    } catch (e) {
      sharesError = describe(e);
      if (!gone) sharesRetry = setTimeout(loadShares, 5000);
    }
  }
  let gone = false;
  onMount(() => {
    serverApi.settings().then((cfg) => { if (cfg?.timeZone) timeZone = cfg.timeZone; }).catch(() => {});
    void loadShares();
    return () => {
      gone = true;
      selectionId++;
      clearTimeout(sharesRetry);
    };
  });

  let generation = 0;
  async function load() {
    const request = ++generation;
    clearSelection();
    listing = null;
    error = "";
    try {
      const result = await api.list(share, path, snapshot?.name);
      if (request !== generation) return;
      listing = result;
      error = "";
    } catch (e) {
      if (request !== generation) return;
      error = describe(e);
      listing = null;
    }
  }
  function onVisible(node: HTMLElement, more: () => void) {
    const observer = new IntersectionObserver(([entry]) => {
      if (entry.isIntersecting) more();
    }, { rootMargin: "200px" });
    observer.observe(node);
    return { destroy: () => observer.disconnect() };
  }

  let pendingPage: FileListing | null = null;
  async function moreEntries() {
    const page = listing;
    if (!page?.next || pendingPage === page) return;
    pendingPage = page;
    try {
      const result = await api.list(share, path, snapshot?.name, page.next);
      if (page !== listing) return;
      const seen = new Set(page.entries.map(e => e.name));
      page.entries.push(...result.entries.filter(e => !seen.has(e.name)));
      page.next = result.next;
    } catch (e) {
      if (page === listing) error = describe(e);
    } finally {
      if (pendingPage === page) pendingPage = null;
    }
  }

  function open(nextShare: string, nextPath: string) {
    binOpen = false;
    if (nextShare !== share) { snapshot = null; undo = undefined; }
    query = "";
    share = nextShare;
    path = nextPath;
    load();
  }

  const kindOf = (e: FileEntry) => {
    if (e.kind === "folder") return "folder";
    const ext = e.name.split(".").pop()?.toLowerCase() ?? "";
    if (["jpg", "jpeg", "png", "gif", "webp", "avif", "svg"].includes(ext)) return "image";
    if (["mp4", "m4v", "webm", "mov"].includes(ext)) return "video";
    if (["mp3", "m4a", "ogg", "opus", "flac", "wav"].includes(ext)) return "audio";
    if (["txt", "md", "log", "csv", "json", "toml", "yaml", "yml", "ini", "conf", "srt"].includes(ext)) return "text";
    return "file";
  };
  const iconOf = { folder: "folder", image: "image", video: "film", audio: "film", text: "file-text", file: "file" } as const;

  function activate(e: FileEntry) {
    if (e.kind === "folder") return open(share, join(path, e.name));
    const kind = kindOf(e);
    if (kind === "file") return download(e.name);
    show(e);
  }
  function download(name: string, folder = false) {
    const a = document.createElement("a");
    a.href = folder ? api.archive(share, join(path, name), snapshot?.name) : api.url(share, join(path, name), { snapshot: snapshot?.name });
    a.download = folder ? name + ".zip" : name;
    a.click();
  }
  async function downloadSelection() {
    try {
      if (tooLarge({ path, names: selected, snapshot: snapshot?.name })) {
        showToast("error", t("files-selection-bytes"));
        return;
      }
      const { ticket } = await api.prepareSelection(share, path, selected, snapshot?.name);
      const a = document.createElement("a");
      a.href = api.selection(share, ticket);
      a.download = "selection.zip";
      a.click();
    } catch (err) {
      error = describe(err);
    }
  }
  function toggle(name: string) {
    complete = false;
    selected = chosen.has(name) ? selected.filter((n) => n !== name) : [...selected, name];
  }
  const allSelected = $derived(complete || (!listing?.next && visible.length > 0 && selected.length === visible.length));

  let previewing = $state<FileEntry | null>(null);
  let previewOpen = $state(false);
  const PREVIEW_BYTES = 262_144;
  let previewText = $state<string | null>(null);
  let previewError = $state("");
  async function show(e: FileEntry) {
    previewing = e;
    previewText = null;
    previewError = "";
    previewOpen = true;
    if (kindOf(e) === "text") {
      try {
        const response = await fetch(api.url(share, join(path, e.name), { snapshot: snapshot?.name, inline: true }), e.size ? { headers: { Range: `bytes=0-${PREVIEW_BYTES - 1}` } } : undefined);
        if (!response.ok) {
          const { code = "http-error", message = "" } = await response.json().catch(() => ({}));
          throw new ApiFailure(response.status, code, message);
        }
        const text = await response.text();
        if (previewing === e) previewText = text;
      } catch (err) {
        if (previewing === e) previewError = describe(err instanceof TypeError ? new ApiFailure(0, "unreachable", "") : err);
      }
    }
  }

  type Change = "mkdir" | "rename" | "delete" | "move" | "copy" | "restore";
  let change = $state<Change | null>(null);
  const changeIcon: Record<Change, string> = { mkdir: "folder-plus", rename: "pencil", delete: "trash-2", move: "folder-input", copy: "copy", restore: "history" };
  let changeOpen = $state(false);
  let newName = $state("");
  let busy = $state(false);
  let progress = $state("");
  let changeError = $state("");
  function start(next: Change) {
    if (selecting || (tooMany && next !== "mkdir")) return;
    if (busy) return;
    versions = undefined;
    const permanent = !!listing?.networkDeleted && (path === listing.networkDeleted || path.startsWith(listing.networkDeleted + "/"));
    if (next === "delete" && !permanent) {
      void discardSelection();
      return;
    }
    change = next;
    changeError = "";
    newName = next === "rename" ? selected[0] : "";
    if (next === "move" || next === "copy") {
      moveShare = writable ? share : destinations[0]?.name ?? "";
      void browse("");
    }
    changeOpen = true;
  }
  let activeRestore = $state<{ share: string; job: string } | null>(null);
  async function cancel() {
    if (!activeRestore) {
      if (!busy) changeOpen = false;
      return;
    }
    try {
      await api.cancelRestore(activeRestore.share, activeRestore.job);
    } catch (e) {
      changeError = describe(e);
    }
  }

  async function confirm() {
    const c = change;
    if (!c) return;
    busy = true;
    changeError = "";
    try {
      const paths = selected.map((n) => join(path, n));
      if ((c === "move" && tooLarge({ paths, to: movePath })) ||
          (c === "copy" && tooLarge({ from: share, paths, to: movePath })) ||
          (c === "delete" && tooLarge({ paths })) ||
          (c === "restore" && tooLarge({ snapshot: snapshot?.name, paths, background: true }))) {
        changeError = t("files-selection-bytes");
        return;
      }
      if (c === "mkdir") await api.mkdir(share, path, newName.trim());
      if (c === "rename") await api.rename(share, paths[0], newName.trim());
      if (c === "delete") await api.remove(share, paths, versions);
      if (c === "move") await api.move(share, paths, movePath);
      if (c === "copy" || (c === "restore" && snapshot)) {
        const destination = c === "copy" ? moveShare : share;
        let result = c === "copy"
          ? await api.copy(share, paths, destination, movePath)
          : await api.restore(destination, snapshot!.name, paths);
        while ("job" in result) {
          activeRestore = { share: destination, job: result.job };
          progress = t(c === "copy" ? "files-copy-progress" : "files-restore-progress", { count: result.files ?? 0, size: bytes(result.bytes ?? 0) });
          await new Promise((resolve) => setTimeout(resolve, 500));
          const { job } = result;
          result = await keepAsking(() => api.restoreStatus(destination, job));
        }
        const { restored } = result;
        showToast("success", t(c === "copy" ? "files-copy-done" : "files-restored", { count: restored.length }), restored.join(", "));
        if (c === "restore") {
          if (share !== destination) return;
          snapshot = null;
        }
      } else {
        showToast("success", t(`files-${c}-done`, { count: paths.length }));
      }
      changeOpen = false;
      await load();
    } catch (e) {
      if (c === "move" || c === "delete") {
        changeOpen = false;
        showToast("error", t(c === "move" ? "files-move" : "files-delete"), describe(e));
        await load();
      } else {
        changeError = describe(e);
      }
    } finally {
      activeRestore = null;
      progress = "";
      busy = false;
    }
  }
  const badName = $derived(newName.includes("/") || newName.trim() === "." || newName.trim() === "..");
  const nameOk = $derived(newName.trim().length > 0 && !badName);
  // A new name has not been refused yet.
  $effect(() => {
    void newName;
    changeError = "";
  });

  const destinations = $derived((shares ?? []).filter((s) => s.level === "write" && !s.readOnly && s.restore !== false));
  let moveShare = $state("");
  let browsed = $state(false);
  let movePath = $state("");
  let moveFolders = $state<string[]>([]);
  let moveCursor = $state<string | null>(null);
  let moveRequest = 0;
  async function browse(to: string, cursor?: string) {
    const request = ++moveRequest;
    moveCursor = null;
    changeError = "";
    if (!cursor) {
      browsed = false;
      moveFolders = [];
    }
    movePath = to;
    try {
      const l = await api.list(moveShare, to, undefined, cursor);
      if (request !== moveRequest) return;
      browsed = l.writable;
      moveFolders.push(...l.entries.filter((e) => e.kind === "folder" &&
        !(moveShare === share && to === path && chosen.has(e.name))).map((e) => e.name));
      if (l.entries.every(e => e.kind === "folder")) moveCursor = l.next ?? null;
    } catch (e) {
      if (request === moveRequest) changeError = describe(e);
    }
  }
  const moveBlocked = $derived(!browsed || (moveShare === share && (selected.some((n) => movePath === join(path, n) || movePath.startsWith(join(path, n) + "/")) || movePath === path)));

  let snapshots = $state<FileSnapshot[] | null>(null);
  let snapshotError = $state("");
  let snapshotsOpen = $state(false);
  async function chooseSnapshot() {
    snapshots = null;
    snapshotError = "";
    snapshotsOpen = true;
    try {
      snapshots = (await api.snapshots(share)).sort((a, b) => b.createdAt - a.createdAt);
    } catch (e) {
      snapshotError = describe(e);
    }
  }
  function useSnapshot(s: FileSnapshot | null) {
    snapshot = s;
    path = "";
    snapshotsOpen = false;
    load();
  }
  let folderRestore = $state<{ share: string; name: string; path: string; snapshot: string; when: string } | null>(null);
  function restoreFolder(from: FileSnapshot, at: string) {
    folderRestore = { share, name: at.split("/").pop() || shareLabel(current, share), path: at, snapshot: from.name, when: when(from.createdAt) };
  }
  async function continueRestore() {
    const [on, last] = [share, current?.interrupted];
    if (!last) return;
    try {
      const from = (await api.snapshots(on)).find((s) => s.name === last.snapshot);
      if (share !== on) return;
      if (from) restoreFolder(from, last.path);
      else showToast("error", t("files-restore-version-gone"));
    } catch (e) {
      showToast("error", describe(e));
    }
  }
  async function dismissRestore() {
    const last = current?.interrupted;
    if (!last) return;
    try {
      await api.restoreFolder(share, last.snapshot, last.path, "dismiss");
      await refreshShares();
    } catch (e) {
      showToast("error", describe(e));
    }
  }
  async function refreshShares() {
    const found = await api.shares().catch(() => null);
    if (found && shares) shares = shares.map((s) => found.find((f) => f.name === s.name) ?? s);
  }
  async function folderRestored() {
    await refreshShares();
    snapshot = null;
    await load();
  }
  let timeZone = $state("");
  const when = (at: number) => new Date(at * 1000).toLocaleString(dateLocale(), { dateStyle: "medium", timeStyle: "short", ...(timeZone ? { timeZone } : {}) });

  function comparison(entry: FileEntry) {
    const live = entry.current;
    if (!live) return t("files-live-missing");
    if (live.kind !== entry.kind) return t("files-live-different");
    if (live.modified === entry.modified && (entry.kind === "folder" || live.size === entry.size)) return t(entry.kind === "folder" ? "files-live-folder" : "files-live-same");
    return t("files-live-now", { details: [entry.kind === "file" ? bytes(live.size) : "", when(live.modified)].filter(Boolean).join(" · ") });
  }

  let picker = $state<HTMLInputElement>();
  let folderPicker = $state<HTMLInputElement>();
  let dragging = $state(false);
  let uploading = $state(false);
  let active = $state("");
  let fraction = $state(0);
  let failures = $state<{name:string; reason:string}[]>([]);

  askBeforeLeaving(() => (uploading ? { title: t("leave-upload-title"), text: t("leave-upload-text"), confirm: t("leave-page") } : null));
  type Destination = { share: string; path: string };
  let retry = $state<{ into: Destination; items: UploadItem[] } | null>(null);
  let uploadController: AbortController | null = null;
  onDestroy(() => uploadController?.abort());

  function uploadReason(error: unknown) {
    if (error instanceof DOMException && error.name === "AbortError") return t("files-upload-cancelled");
    if (error instanceof ApiFailure && error.code === "upload-stalled") return t("files-upload-stalled");
    if (error instanceof ApiFailure && error.code === "upload-offline") return t("files-upload-offline");
    return describe(error);
  }

  async function runUpload(into: Destination, source: UploadItem[] | Promise<UploadItem[]>) {
    const controller = new AbortController();
    const offline = () => controller.abort(new ApiFailure(0, "upload-offline", "network disconnected"));
    const pending: UploadItem[] = [];
    uploadController = controller;
    window.addEventListener("offline", offline);
    uploading = true;
    const release = holdTab();
    active = "";
    fraction = 0;
    failures = [];
    retry = null;
    try {
      await transfer(api, into.share, into.path, await source,
        (name, done) => { active = name; fraction = done; },
        (name, error, items) => {
          failures.push({ name, reason: uploadReason(error) });
          pending.push(...items);
        }, controller.signal);
    } catch (error) {
      failures.push({ name: t("files-upload"), reason: uploadReason(error) });
    } finally {
      window.removeEventListener("offline", offline);
      uploadController = null;
      retry = pending.length ? { into, items: pending } : null;
      release();
      uploading = false;
      if (into.share === share && into.path === path && !snapshot) await load();
    }
  }

  function upload(source: FileList | DataTransfer) {
    if (selecting || uploading || !writable) return;
    void runUpload({ share, path }, "items" in source ? dropped(source) : picked(source));
  }

  function retryUpload() {
    if (retry && !uploading) void runUpload(retry.into, retry.items);
  }
  function choose(input: HTMLInputElement) {
    if (input.files?.length) void upload(input.files);
    input.value = "";
  }
  function drop(event: DragEvent) {
    event.preventDefault();
    dragging = false;
    if (event.dataTransfer?.files.length) void upload(event.dataTransfer);
  }

  $effect(() => {
    if (!initialPreview || !listing) return;
    untrack(() => {
      const first = listing?.entries.find((e) => kindOf(e) === "image");
      if (initialPreview === "preview" && first) show(first);
      if (initialPreview === "snapshots") chooseSnapshot();
      if (initialPreview === "delete" && listing?.entries[0] && !undo) {
        selected = [listing.entries[0].name];
        start("delete");
      }
    });
  });
</script>

<svelte:window onkeydown={onKeyDown} />

<PageHeader title={t("files-title")} description={t("files-description")}>
  {#snippet actions()}
    {#if shares && shares.length > 1}
      <div class="share-picker">
        <Icon name="share-2" size={14} />
        <span class="share-label">{t("files-share")}</span>
        <Select label={t("files-share")} value={share} options={shares.map((s) => ({ value: s.name, label: shareLabel(s) }))} onchange={(v) => open(v, "")} />
      </div>
    {/if}
    {#if writable && !binOpen}
      <Button size="lg" icon="folder-plus" disabled={selecting} onclick={() => start("mkdir")}>{t("files-new-folder")}</Button>
      <Button size="lg" icon="upload" disabled={selecting || uploading} onclick={() => folderPicker?.click()}>{t("files-upload-folder")}</Button>
      <input class="hidden" type="file" webkitdirectory multiple bind:this={folderPicker} onchange={(e) => choose(e.currentTarget)} />
      <Button variant="primary" size="lg" icon="upload" disabled={selecting || uploading} onclick={() => picker?.click()}>{t("files-upload")}</Button>
      <input class="hidden" type="file" multiple bind:this={picker} onchange={(e) => choose(e.currentTarget)} />
    {/if}
  {/snippet}
</PageHeader>

{#if !shares && sharesError}
  <Section>
    <Row icon="triangle-alert" title={t("files-shares-unknown")} subtitle={sharesError}>
      {#snippet trailing()}<Button onclick={loadShares}>{t("ui-pools-retry")}</Button>{/snippet}
    </Row>
  </Section>
{:else if shares && shares.length === 0}
  <Section><Row icon="folder-lock" title={t("files-no-shares")} subtitle={t("files-no-shares-hint")} /></Section>
{:else if shares}
  {#if binOpen}
    <div class="bar">
      <Button variant="ghost" icon="chevron-left" onclick={() => open(share, path)}>{t("change-back")}</Button>
      <strong>{t("files-recent")}</strong>
      <span class="muted">{t("files-kept")}</span>
    </div>
    <Section title={shareLabel(current, share)}>
      {#if listing?.networkDeleted}
        <Row icon="network" title={t("files-recycle-bin-hint")} onclick={() => open(share, listing!.networkDeleted!)} />
      {/if}
      {#if binError}
        <p class="error" role="alert">{binError}</p>
      {:else if !removed}
        <p class="muted">{t("loading")}</p>
      {:else if !removed.length && !listing?.networkDeleted}
        <Row icon="trash-2" title={t("files-empty")} />
      {:else}
        {#each removed as item (item.id)}
          <Row icon="file" title={item.path} subtitle={when(item.deletedAt)}>
            {#snippet trailing()}
              <Button disabled={busy} onclick={() => recover([item.id])}>{t("files-restore")}</Button>
              <Button disabled={busy} variant="destructive" onclick={() => { purge = item; purgeOpen = true; }}>{t("files-erase")}</Button>
            {/snippet}
          </Row>
        {/each}
      {/if}
    </Section>
  {:else}
  {#if undo && undo.share === share && !snapshot}
    {@const last = undo}
    <div class="undo" role="status">
      <Icon name="trash-2" size={16} />
      <span>{t("files-moved-recent")}</span>
      <Button disabled={busy} onclick={() => recover(last.ids)}>{t("net-undo")}</Button>
      <Button variant="ghost" onclick={() => undo = undefined}>{t("close")}</Button>
    </div>
  {/if}
  <div class="bar">
    <nav class="crumbs" aria-label={t("files-location")}>
      <button type="button" onclick={() => open(share, "")}><Icon name="share-2" size={14} />{shareLabel(current, share)}</button>
      {#each crumbs as crumb, i (i)}
        <Icon name="chevron-right" size={14} />
        <button type="button" onclick={() => open(share, crumbs.slice(0, i + 1).join("/"))}>{crumb}</button>
      {/each}
    </nav>
    <div class="tools" role="toolbar" aria-label={t("files-actions")}>
      {#if selecting}
        <span role="status">{t("loading")}</span>
      {:else if selected.length}
        <span class="count">{t("files-selected", { count: selected.length })}</span>
        {@const kind = listing?.entries.find((e) => e.name === selected[0])?.kind}
        {#if selected.length > 1}
          <Button icon="download" disabled={selected.length > 100_000} onclick={downloadSelection}>{t("files-download-zip")}</Button>
        {:else if kind === "folder"}
          <Button icon="download" onclick={() => download(selected[0], true)}>{t("files-download-zip")}</Button>
        {:else if selected.length === 1 && kind === "file"}
          <Button icon="download" onclick={() => download(selected[0])}>{t("files-download")}</Button>
        {/if}
        {#if snapshot && (current?.level === "write" || current?.restore)}
          <Button variant="primary" icon="rotate-ccw" disabled={tooMany} onclick={() => start("restore")}>{t("files-restore")}</Button>
        {:else if writable}
          {#if selected.length === 1}<Button icon="pencil" onclick={() => start("rename")}>{t("files-rename")}</Button>{/if}
          <Button icon="folder-input" disabled={tooMany} onclick={() => start("move")}>{t("files-move")}</Button>
          <Button icon="copy" disabled={tooMany || !destinations.length} onclick={() => start("copy")}>{t("copy")}</Button>
          <Button variant="destructive" icon="trash-2" disabled={tooMany || busy} onclick={() => start("delete")}>{t("files-delete")}</Button>
        {:else if !snapshot}
          {#if destinations.length}<Button icon="copy" disabled={tooMany} onclick={() => start("copy")}>{t("copy")}</Button>{/if}
          <span class="readonly-tag">{t("files-read-only-tag")}</span>
        {/if}
      {:else if current?.snapshots || writable}
        {#if writable}<Button variant="ghost" icon="trash-2" disabled={busy} onclick={showDeleted}>{t("files-recent")}</Button>{/if}
        {#if current?.snapshots}
        {#if snapshot && (current.level === "write" || current.restore)}
          {@const from = snapshot}
          <Button icon="rotate-ccw" onclick={() => restoreFolder(from, path)}>{path ? t("files-restore-folder") : t("files-restore-share")}</Button>
        {/if}
        <Button icon="history" onclick={chooseSnapshot}>{snapshot ? t("files-other-snapshot") : t("files-snapshots")}</Button>
        {/if}
      {/if}
    </div>
  </div>

  {#if current?.interrupted && !folderRestore}
    <div class="banner">
      <Icon name="triangle-alert" size={16} />
      <span>{t("files-restore-interrupted")}</span>
      <Button variant="ghost" onclick={dismissRestore}>{t("files-restore-dismiss")}</Button>
      <Button onclick={continueRestore}>{t("files-restore-continue")}</Button>
    </div>
  {/if}
  {#if snapshot}
    <div class="banner">
      <Icon name="history" size={16} />
      <span>{t("files-in-snapshot", { when: when(snapshot.createdAt) })}</span>
      <Button variant="ghost" onclick={() => useSnapshot(null)}>{t("files-back-to-now")}</Button>
    </div>
  {:else if current && current.level === "read"}
    <p class="note">{t("files-read-only", { share: shareLabel(current, share) })}</p>
  {/if}

  {#if uploading || failures.length}
    <Section title={uploading ? t("files-uploads") : t("files-upload-stopped")}>
      {#if uploading}
        <Row icon="upload" title={active || t("loading")} subtitle={`${Math.floor(fraction * 100)}%`}>
          {#snippet trailing()}<Button onclick={() => uploadController?.abort()}>{t("cancel")}</Button>{/snippet}
        </Row>
      {/if}
      {#each failures as failure, index}
        <Row icon="triangle-alert" title={failure.name} subtitle={failure.reason}>
          {#snippet trailing()}
            {#if index === 0 && retry && !uploading}
              <Button onclick={retryUpload}>{t("files-upload-retry")}</Button>
            {/if}
          {/snippet}
        </Row>
      {/each}
    </Section>
  {/if}

  <SearchField placeholder="Filter this folder…" bind:value={() => query, (value) => { query = value; clearSelection(); }} />

  {#if tooMany}<p role="status">{t("files-selection-limit")}</p>{/if}
  <!-- svelte-ignore a11y_no_static_element_interactions -->
  <div class="list" class:dragging ondragover={(e) => { e.preventDefault(); dragging = writable && !selecting && !uploading; }} ondragleave={() => (dragging = false)} ondrop={drop}>
    {#if error}
      <p class="error" role="alert">{error}</p>
    {:else if !listing}
      <p class="muted">{t("loading")}</p>
    {:else if query.trim() && !visible.length}
      <p class="muted" role="status">{listing.next ? t("loading") : "No matching files or folders."}</p>
    {:else if listing.entries.length === 0}
      <p class="muted">{writable ? t("files-empty-writable") : t("files-empty")}</p>
    {:else}
      <div class="head" role="row">
        <input type="checkbox" aria-label={t("files-select-all")} disabled={selecting} checked={allSelected} onchange={(e) => { e.currentTarget.checked = allSelected; void selectAll(); }} />
        <span>{t("files-name")}</span><span class="right">{t("files-size")}</span><span class="right">{t("files-modified")}</span>
      </div>
      {#each visible as entry (entry.name)}
        <div class="entry" class:on={chosen.has(entry.name)} role="row">
          <input type="checkbox" aria-label={t("files-select", { name: entry.name })} disabled={selecting} checked={chosen.has(entry.name)} onchange={() => toggle(entry.name)} />
          <button type="button" class="name" disabled={selecting && entry.kind !== "folder"} ondblclick={() => activate(entry)} onclick={() => (entry.kind === "folder" || kindOf(entry) !== "file" ? activate(entry) : toggle(entry.name))}>
            <span class="icon {kindOf(entry)}"><Icon name={iconOf[kindOf(entry)]} size={18} /></span>
            <span class="label">{entry.name}
              {#if snapshot}
                <small class="muted">{comparison(entry)}</small>
              {/if}
            </span>
          </button>
          <span class="right muted">{entry.kind === "folder" ? "" : bytes(entry.size)}</span>
          <span class="right muted" title={when(entry.modified)}>{snapshot ? when(entry.modified) : relativeTime(entry.modified)}</span>
        </div>
      {/each}
    {/if}
    {#if listing?.next && !error}
      {#key listing.next}
        <div use:onVisible={moreEntries}><Button onclick={moreEntries}>{t("files-load-more")}</Button></div>
      {/key}
    {/if}
    {#if writable}<p class="drop-hint">{t("files-drop-hint")}</p>{/if}
  </div>
  {/if}
{:else}
  <p class="muted">{t("loading")}</p>
{/if}

<Dialog bind:open={purgeOpen} dismissible={!busy} icon="trash-2" title={t("files-delete-title", { count: 1, name: purge?.path ?? "" })}>
  <p>{t("files-delete-body")}</p>
  {#snippet actions()}
    <Button autofocus disabled={busy} onclick={() => purgeOpen = false}>{t("cancel")}</Button>
    <Button variant="destructive" disabled={busy} onclick={() => purge && recover([purge.id], true)}>{t("files-erase")}</Button>
  {/snippet}
</Dialog>

<Dialog bind:open={previewOpen} title={previewing?.name ?? ""} wide>
  {#if previewing}
    {@const url = api.url(share, join(path, previewing.name), { snapshot: snapshot?.name, inline: true })}
    {@const kind = kindOf(previewing)}
    <p class="note">{bytes(previewing.size)} · {when(previewing.modified)}{snapshot ? " · " + comparison(previewing) : ""}</p>
    {#if kind === "image"}
      <img class="preview" src={url} alt={previewing.name} />
    {:else if kind === "video"}
      <!-- svelte-ignore a11y_media_has_caption -->
      <video class="preview" src={url} controls></video>
    {:else if kind === "audio"}
      <audio src={url} controls></audio>
    {:else if kind === "text"}
      {#if previewError}<p class="error" role="alert">{previewError}</p>
      {:else}<pre class="preview-text">{previewText ?? t("loading")}</pre>{/if}
      {#if previewText !== null && previewing.size > PREVIEW_BYTES}<p class="note">{t("files-preview-cut")}</p>{/if}
    {/if}
  {/if}
  {#snippet actions()}
    {#if previewing}{@const name = previewing.name}
      <Button icon="download" onclick={() => download(name)}>{t("files-download")}</Button>
      {#if writable}
        <Button icon="pencil" onclick={() => actOnPreview("rename")}>{t("files-rename")}</Button>
        <Button icon="folder-input" onclick={() => actOnPreview("move")}>{t("files-move")}</Button>
        <Button icon="copy" disabled={!destinations.length} onclick={() => actOnPreview("copy")}>{t("copy")}</Button>
        <Button variant="destructive" icon="trash-2" onclick={() => actOnPreview("delete")}>{t("files-delete")}</Button>
      {/if}
    {/if}
    <Button autofocus onclick={() => (previewOpen = false)}>{t("close")}</Button>
  {/snippet}
</Dialog>

<Dialog bind:open={changeOpen} icon={changeIcon[change || "rename"]} dismissible={!busy} title={change ? t(`files-${change}-title`, { count: selected.length, name: selected[0] ?? "" }) : ""}>
  <div class="form">
    {#if change === "mkdir" || change === "rename"}
      <form use:validate={() => !nameOk} onsubmit={(e) => { e.preventDefault(); if (!busy && nameOk) void confirm(); }}>
        <TextField autofocus label={t("files-name")} bind:value={newName} autocomplete="off" error={badName ? t("files-name-bad") : undefined} />
      </form>
    {:else if change === "delete"}
      {#if versions}<p>{t(unavailable ? "files-no-bin" : "error-folder-full")}</p>{/if}
      <p>{t("files-delete-body")}</p>
      {#if selected.length > 1}<ul>{#each selected.slice(0, 8) as n (n)}<li>{n}</li>{/each}{#if selected.length > 8}<li>…</li>{/if}</ul>{/if}
    {:else if change === "restore" && snapshot}
      <p>{t("files-restore-body", { when: when(snapshot.createdAt) })}</p>
      {#if selected.length > 1}<ul>{#each selected.slice(0, 8) as n (n)}<li>{n}</li>{/each}{#if selected.length > 8}<li>…</li>{/if}</ul>{/if}
    {:else if (change === "move" || change === "copy") && !busy}
      {#if change === "copy" && destinations.length > 1}
        <Select label={t("files-share")} value={moveShare} options={destinations.map((s) => ({ value: s.name, label: shareLabel(s) }))}
          onchange={(v) => { moveShare = v; void browse(""); }} />
      {/if}
      {#if change === "move" || destinations.length < 2 || movePath}
      <nav class="crumbs small" aria-label={t(change === "copy" ? "files-copy-title" : "files-move-to")}>
        <button type="button" onclick={() => browse("")}><Icon name="share-2" size={14} />{shareLabel(shares?.find((s) => s.name === moveShare), moveShare)}</button>
        {#each movePath ? movePath.split("/") : [] as crumb, i (i)}
          <Icon name="chevron-right" size={14} />
          <button type="button" onclick={() => browse(movePath.split("/").slice(0, i + 1).join("/"))}>{crumb}</button>
        {/each}
      </nav>
      {/if}
      <div class="folders">
        {#each moveFolders as f (f)}
          <Row icon="folder" title={f} onclick={() => browse(join(movePath, f))} />
        {:else}
          {#if !changeError}<p class="muted">{t(browsed ? "files-move-no-folders" : "loading")}</p>{/if}
        {/each}
        {#if moveCursor}
          <Button onclick={() => browse(movePath, moveCursor!)}>{t("files-load-more")}</Button>
        {/if}
      </div>
    {/if}
    {#if progress}<p role="status">{progress}</p>{/if}
    {#if changeError}<p class="error" role="alert">{changeError}</p>{/if}
  </div>
  {#snippet actions()}
    <Button disabled={busy && !activeRestore} autofocus onclick={cancel}>{t("cancel")}</Button>
    <Button
      variant={change === "delete" ? "destructive" : "primary"}
      disabled={busy} invalid={((change === "mkdir" || change === "rename") && !nameOk) || ((change === "move" || change === "copy") && moveBlocked)}
      onclick={confirm}
    >
      {change === "delete" ? t("files-erase") : change ? t(`files-${change}-confirm`, { count: selected.length }) : ""}
    </Button>
  {/snippet}
</Dialog>

{#if folderRestore}
  <RestoreFolder {api} {...folderRestore} ondone={folderRestored} onclose={() => (folderRestore = null)} />
{/if}

<Dialog bind:open={snapshotsOpen} title={t("files-snapshots-title", { share: shareLabel(current, share) })}>
  <p class="muted">{t("files-snapshots-hint")}</p>
  <div class="folders">
    {#if snapshotError}
      <p class="error" role="alert">{snapshotError}</p>
    {:else if snapshots === null}
      <p class="muted">{t("loading")}</p>
    {:else}
    {#each snapshots as s (s.name)}
      {@const kind = /^auto-(hourly|daily|weekly|monthly)-/.exec(s.name)?.[1] ?? s.automatic?.[0]}
      {@const unnamed = /^[0-9a-f]{32}$/.test(s.name)}
      <Row icon="history" title={when(s.createdAt)} subtitle={[relativeTime(s.createdAt), kind ? t(`snapshot-auto-${kind}`) : unnamed ? "" : t("files-snapshot-manual", { name: s.name })].filter(Boolean).join(" · ")} onclick={() => useSnapshot(s)} />
    {:else}
      <p class="muted">{t("files-snapshots-none")}</p>
    {/each}
    {/if}
  </div>
  {#snippet actions()}<Button autofocus onclick={() => (snapshotsOpen = false)}>{t("close")}</Button>{/snippet}
</Dialog>

<style>
  .hidden { display: none; }
  .bar { display: flex; align-items: center; justify-content: space-between; gap: var(--enz-space-6); flex-wrap: wrap; min-height: 36px; }
  .crumbs { display: flex; align-items: center; gap: var(--enz-space-2); flex-wrap: wrap; color: var(--enz-text-muted); }
  .crumbs button { display: inline-flex; align-items: center; gap: var(--enz-space-2); padding: var(--enz-space-2) var(--enz-space-3); border: 0; border-radius: var(--enz-shape-row); background: transparent; color: var(--enz-text); font: inherit; font-weight: var(--enz-weight-medium); cursor: pointer; }
  .crumbs button:hover { background: var(--enz-overlay-hover); }
  .crumbs.small { font-size: var(--enz-text-label); }
  .tools { display: flex; align-items: center; gap: var(--enz-space-3); flex-wrap: wrap; }
  .share-picker {
    display: inline-flex;
    align-items: center;
    gap: var(--enz-space-2);
    padding: 0 var(--enz-space-1) 0 var(--enz-space-4);
    border: var(--enz-stroke-hairline) solid var(--enz-border-strong, var(--enz-border));
    border-radius: var(--enz-radius-full);
    background: var(--enz-surface);
    color: var(--enz-text-muted);
  }
  .share-label { font-size: var(--enz-text-label); font-weight: var(--enz-weight-medium); }
  .readonly-tag {
    padding: var(--enz-space-1) var(--enz-space-3);
    border-radius: var(--enz-radius-full);
    background: var(--enz-surface-alt);
    color: var(--enz-text-muted);
    font-size: var(--enz-text-label);
  }
  .count { color: var(--enz-text-muted); font-size: var(--enz-text-label); margin-inline-end: var(--enz-space-2); }
  .undo { position: fixed; bottom: 24px; left: 50%; transform: translateX(-50%); z-index: 5; width: min(32rem, calc(100vw - 32px)); box-sizing: border-box; box-shadow: 0 4px 20px #0002; display: flex; align-items: center; flex-wrap: wrap; gap: 10px; padding: 10px 16px; border: 1px solid var(--enz-border); border-radius: var(--enz-shape-card); background: var(--enz-surface); }
  .undo span { flex: 1 1 14rem; }
  .banner { display: flex; align-items: center; gap: var(--enz-space-4); padding: var(--enz-space-3) var(--enz-space-6); border-radius: var(--enz-shape-card); background: var(--enz-warning-soft); color: var(--enz-tone-warning-fg); }
  .banner span { flex: 1; }
  .note { margin: 0; color: var(--enz-text-muted); font-size: var(--enz-text-label); }
  .list { display: flex; flex-direction: column; padding: var(--enz-space-3) var(--enz-space-5); border-radius: var(--enz-shape-card); background: var(--enz-surface); border: 2px solid transparent; }
  .list.dragging { border-color: var(--enz-accent); border-style: dashed; }
  .head, .entry { display: grid; grid-template-columns: 24px minmax(0, 1fr) 110px 140px; align-items: center; gap: var(--enz-space-5); padding: 0 var(--enz-space-3); }
  .head { min-height: 36px; font-size: var(--enz-text-label); font-weight: var(--enz-weight-semibold); color: var(--enz-text-muted); border-bottom: var(--enz-stroke-hairline) solid var(--enz-border); }
  .entry { min-height: 44px; border-radius: var(--enz-shape-row); }
  .entry:hover { background: var(--enz-overlay-hover); }
  .entry.on { background: var(--enz-sidebar-selected-bg); }
  .name { display: flex; align-items: center; gap: var(--enz-space-4); min-width: 0; padding: 0; border: 0; background: transparent; color: var(--enz-text); font: inherit; text-align: start; cursor: pointer; }
  .label small { display: block; font-size: var(--enz-text-footnote); margin-top: 2px; text-overflow: ellipsis; overflow: hidden; }
  .entry:has(small) { min-height: 60px; }
  .label { overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  .icon { display: grid; place-items: center; width: 30px; height: 30px; border-radius: 8px; background: var(--enz-overlay-hover); color: var(--enz-text-muted); flex: none; }
  .icon.folder { color: var(--enz-accent); }
  .entry:has(small) .right { white-space: normal; }
  .right { text-align: end; font-size: var(--enz-text-label); white-space: nowrap; }
  .muted { color: var(--enz-text-muted); }
  .list > .muted, .list > .error { margin: var(--enz-space-6) var(--enz-space-3); }
  .error { color: var(--enz-error); }
  .drop-hint { margin: var(--enz-space-4) var(--enz-space-3) var(--enz-space-2); font-size: var(--enz-text-footnote); color: var(--enz-text-muted); text-align: center; }
  .preview { display: block; width: 100%; max-height: 70vh; object-fit: contain; border-radius: var(--enz-shape-card); background: #000; }
  .preview-text { margin: 0; max-height: 60vh; overflow: auto; padding: var(--enz-space-5); border-radius: var(--enz-shape-row); background: var(--enz-surface-alt); font-family: var(--enz-font-mono); font-size: var(--enz-text-label); white-space: pre-wrap; overflow-wrap: anywhere; }
  .form { display: flex; flex-direction: column; gap: var(--enz-space-5); color: var(--enz-text); }
  .form p { margin: 0; color: var(--enz-text-muted); }
  .form ul { margin: 0; padding-inline-start: var(--enz-space-8); }
  .folders { display: flex; flex-direction: column; max-height: 40vh; overflow: auto; margin: 0 calc(var(--enz-space-5) * -1); }
  @media (max-width: 720px) {
    .head, .entry { grid-template-columns: 24px minmax(0, 1fr) 80px; }
    .head > :last-child, .entry > :last-child { display: none; }
  }
</style>
