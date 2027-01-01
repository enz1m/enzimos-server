<script lang="ts">
  // The file browser: shares, the files of one of them or what a search found, and the chosen
  // file. The server checks every step against the person's access to the share.
  import { onAssistantChange } from "../lib/assistant/changes";
  import { onDestroy, onMount, tick, untrack } from "svelte";
  import { MediaQuery } from "svelte/reactivity";
  import { ApiFailure, api as serverApi, files as liveFiles, keepAsking, type DeletedFile, type DeletedFiles, type FileEntry, type FileListing, type FileOrder, type FileShare, type FileSnapshot, type FilesFound } from "../lib/api/client";
  import FileDetails from "../lib/files/FileDetails.svelte";
  import FileMenu from "../lib/files/FileMenu.svelte";
  import FilePreview from "../lib/files/FilePreview.svelte";
  import RestoreFolder from "../lib/files/RestoreFolder.svelte";
  import { everything, tooLarge } from "../lib/files/filter";
  import { among, compare, deleteKey, fits, folderOf, halves, ICONS, isDelete, join, keyOf, kindOf, repeated, shortcut, tops, within, type Action, type Item } from "../lib/files/items";
  import { shareTitle } from "../lib/files/names";
  import { dropped, picked, transfer, type UploadItem } from "../lib/files/transfers";
  import { describe } from "../lib/errors";
  import { askBeforeLeaving, holdTab } from "../lib/leaving.svelte";
  import { holdPage } from "../lib/updated";
  import { bytes, relativeTime } from "../lib/format";
  import { dateLocale, t } from "../lib/i18n";
  import { clearTransientToasts } from "../lib/ui/toast.svelte";
  import { Button, Dialog, Icon, IconButton, Row, SearchField, Segmented, Select, SplitView, TextField, showToast } from "../lib/ui";
  import { validate } from "../lib/ui/validation";

  type FilesApi = typeof liveFiles;
  let { api = liveFiles, account = "", preview: initialPreview, initialShare, initialSnapshot, target }: { api?: FilesApi; account?: string; preview?: string; initialShare?: string; initialSnapshot?: FileSnapshot; /** A folder to show, or its `deleted` files or `snapshots`. */ target?: { share: string; view?: string } } = $props();

  const wide = new MediaQuery("(min-width: 1101px)", true);
  let root = $state<HTMLElement>();
  let grid = $state<HTMLElement>();
  /** On a phone: the files are shown, not the shares. */
  let inside = $state(false);

  let shares = $state.raw<FileShare[] | null>(null);
  let share = $state("");
  let path = $state("");
  let snapshot = $state.raw<FileSnapshot | null>(null);
  let order = $state.raw<FileOrder>({ sort: "name" });
  /** What the folder's list answers. An answer to anything else is not shown. */
  const wanted = $derived(JSON.stringify([share, path, snapshot?.name, order.sort, order.down]));
  let loaded = $state.raw<{ wanted: string; page: FileListing } | null>(null);
  const listing = $derived(loaded?.wanted === wanted ? loaded.page : null);
  let error = $state("");
  const current = $derived(shares?.find((s) => s.name === share));
  /** The open share is no longer listed. Files stays where it is, and nothing can be changed there. */
  const absent = $derived(!!shares && !!share && !current);
  const shareLabel = (s: FileShare | undefined, fallback = "") => (s && shareTitle(s, shares ?? [])) || fallback;
  const shareNamed = (name: string) => shareLabel(shares?.find((s) => s.name === name), name);
  const editable = (s: FileShare | undefined) => s?.level === "write" && !s.readOnly;
  const crumbs = $derived(path ? path.split("/") : []);

  let query = $state("");
  let scope = $state("all");
  /** The same for a search. */
  const sought = $derived(JSON.stringify([query.trim(), scope === "here" && [share, path, snapshot?.name]]));
  let results = $state.raw<{ sought: string; parts: FilesFound[] }>({ sought: "", parts: [] });
  const found = $derived(results.sought === sought ? results.parts : []);
  let searching = $state(false);
  let searchError = $state("");
  let searches = $state(0);
  const finding = $derived(query.trim().length > 0);
  /** The earlier version the shown entries come from. */
  const version = $derived(finding && scope === "all" ? null : snapshot);

  const items = $derived.by((): Item[] => {
    if (finding) return found.flatMap((part) => part.entries.map((entry) => ({ ...entry, share: part.share }))).sort(compare(order));
    return (listing?.entries ?? []).map((entry) => ({ ...entry, share, path: join(path, entry.name) }));
  });
  const places = $derived(new Map(items.map((item, i) => [keyOf(item), i])));
  const waiting = $derived(finding ? searching : !listing && !error);
  const writable = $derived(!finding && !absent && !!listing?.writable && !snapshot);

  $effect(() => {
    const [name, question] = [query.trim(), sought];
    const within = scope === "here" ? { share, path, snapshot: snapshot?.name } : undefined;
    void searches;
    untrack(clearSelection);
    if (!name) {
      searching = false;
      untrack(() => {
        if (shares?.length && !listing && asked !== wanted) void load();
      });
      return;
    }
    untrack(() => (binOpen = false));
    searching = true;
    searchError = "";
    const controller = new AbortController();
    const timer = setTimeout(async () => {
      let parts: FilesFound[] = [];
      try {
        await api.search(name, within, (part) => {
          if (controller.signal.aborted) return;
          parts.push(part);
          results = { sought: question, parts: [...parts] };
        }, controller.signal);
        if (controller.signal.aborted) return;
        results = { sought: question, parts };
        searching = false;
        for (const late of parts.filter((part) => part.unfinished)) {
          if (controller.signal.aborted) return;
          const folder = within ?? { share: late.share, path: "" };
          await api.search(name, { ...folder, retry: "true" }, (answer) => {
            if (controller.signal.aborted || answer.unfinished || answer.share !== late.share) return;
            parts = parts.map((part) => part === late ? answer : part);
            results = { sought: question, parts };
          }, controller.signal).catch(() => {});
        }
      } catch (e) {
        if (controller.signal.aborted) return;
        results = { sought: question, parts };
        searching = false;
        searchError = describe(e instanceof TypeError ? new ApiFailure(0, "unreachable", "") : e);
      }
    }, 250);
    return () => {
      clearTimeout(timer);
      controller.abort();
    };
  });
  const partsWith = (flag: "more" | "unfinished") => found.filter((part) => part[flag]);
  const unread = $derived((finding ? found : [listing]).reduce((all, part) => all + (part?.unread ?? 0), 0));
  const named = (parts: FilesFound[]) => parts.map((part) => shareNamed(part.share)).join(", ");
  function search(text: string) {
    if (!query.trim() && text.trim()) scope = snapshot ? "here" : "all";
    query = text;
  }

  let selected = $state.raw<Item[]>([]);
  let selecting = $state(false);
  let selectionId = 0;
  let complete = $state(false);
  /** Where the arrow keys are, and where a range began. */
  let at = $state("");
  let anchor = "";
  const chosen = $derived(new Set(selected.map(keyOf)));
  const one = $derived(selected.length === 1 ? selected[0] : undefined);
  const tooMany = $derived(selected.length > 10_000);
  const allSelected = $derived(complete || (!listing?.next && items.length > 0 && selected.length === items.length));
  function clearSelection() {
    selectionId++;
    selecting = complete = false;
    selected = [];
  }
  function pick(item: Item) {
    clearSelection();
    selected = [item];
    at = anchor = keyOf(item);
  }
  function toggle(item: Item) {
    const key = keyOf(item);
    const rest = selected.filter((other) => keyOf(other) !== key);
    complete = false;
    selected = rest.length < selected.length ? rest : [...selected, item];
    at = anchor = key;
  }
  function pickTo(item: Item) {
    const [from, to] = [places.get(anchor) ?? 0, places.get(keyOf(item)) ?? 0];
    complete = false;
    selected = items.slice(Math.min(from, to), Math.max(from, to) + 1);
    at = keyOf(item);
  }
  async function selectAll() {
    if (selecting) return;
    clearSelection();
    if (finding) {
      selected = items;
      return;
    }
    const page = listing;
    if (!page) return;
    const [id, request] = [selectionId, generation];
    selecting = true;
    try {
      const all = await everything<FileEntry>(page, (cursor) => api.list(share, path, snapshot?.name, cursor, { ...order, limit: 2000 }), () => id === selectionId && request === generation);
      if (id !== selectionId || !all) return;
      selected = all.map((entry) => ({ ...entry, share, path: join(path, entry.name) }));
      complete = true;
    } catch (e) {
      if (id === selectionId) showToast("error", t("files-selection-failed"), describe(e));
    } finally {
      if (id === selectionId) selecting = false;
    }
  }

  async function focusRow(key: string) {
    await tick();
    const row = grid?.querySelector<HTMLElement>(`[data-row="${places.get(key)}"]`);
    row?.focus({ preventScroll: true });
    row?.scrollIntoView({ block: "nearest" });
  }
  function step(e: KeyboardEvent) {
    const last = items.length - 1;
    const now = places.get(at) ?? -1;
    const next = { ArrowDown: Math.min(now + 1, last), ArrowUp: Math.max(now - 1, 0), Home: 0, End: last }[e.key];
    if (next === undefined || last < 0) return false;
    if (e.shiftKey && places.has(anchor)) pickTo(items[next]);
    else pick(items[next]);
    void focusRow(at);
    return true;
  }

  let binOpen = $state(false);
  let removed = $state<DeletedFiles>();
  let binError = $state("");
  let undo = $state<{ share: string; ids: string[] }>();
  let purge = $state<DeletedFile>();
  let purgeOpen = $state(false);
  let versions = $state<string[]>();
  let unavailable = $state(false);
  function switchDeleted(name: string) {
    if (name === share) return;
    open(name, "");
    void showDeleted();
  }
  async function showDeleted() {
    clearSelection();
    query = "";
    inside = true;
    if (snapshot) {
      snapshot = null;
      void load();
    }
    const target = share;
    binOpen = true;
    removed = undefined;
    binError = "";
    await loadDeleted(target);
  }
  async function loadDeleted(target: string) {
    try {
      const result = await api.deleted(target);
      if (target === share) removed = { ...result, items: result.items.sort((a, b) => b.deletedAt - a.deletedAt) };
    } catch (e) {
      if (target === share) binError = describe(e);
    }
  }

  const keptNetwork = $derived(
    !removed ? ""
    : removed.networkDays ? t("files-kept-network", { days: removed.networkDays })
    : listing?.networkDeleted || removed.more || removed.items.some((item) => item.network) ? t("files-kept-network-off") : t("files-kept-network-none"),
  );
  const deletedBy = (item: DeletedFile) =>
    item.deletedBy === undefined ? "" : " · " + (item.deletedBy ? t("files-deleted-by", { name: item.deletedBy }) : t("files-deleted-by-unknown"));

  async function recover(ids: string[], erase = false, target = share) {
    if (busy) return;
    busy = true;
    try {
      if (erase) await api.purge(target, ids, purge?.deletedBy !== undefined);
      else {
        const { renamed = [] } = await api.undelete(target, ids);
        if (renamed.length) {
          const names = renamed.slice(0, 3).map((name) => `“${name}”`).join(", ") + (renamed.length > 3 ? " …" : "");
          showToast("success", t("files-restored", { count: ids.length }), t("files-restored-renamed", { count: renamed.length, names }));
        }
      }
      if (undo?.ids.some((id) => ids.includes(id))) undo = undefined;
      purgeOpen = false;
      if (target !== share && !finding) return;
      if (removed) removed.items = removed.items.filter((item) => !ids.includes(item.id));
      if (binOpen && removed?.more) await loadDeleted(target);
      if (!binOpen) await refresh();
    } catch (e) {
      purgeOpen = false;
      showToast("error", t("files-recent"), describe(e));
      if (binOpen && target === share) await showDeleted();
    } finally { busy = false; }
  }

  async function discardSelection() {
    const target = selected[0].share;
    const before = tops(selected);
    const paths = before.map((item) => item.path);
    if (tooLarge({ paths })) {
      showToast("error", t("files-delete"), t("files-selection-bytes"));
      return;
    }
    busy = true;
    const request = generation;
    try {
      const { ids, remaining, error: refusal } = await api.trash(target, paths);
      clearTransientToasts();
      if (ids.length) undo = { share: target, ids };
      if (request !== generation) return;
      await refresh();
      if (generation !== request + 1 || (!finding && !listing) || !refusal) return;
      if (remaining?.length && (refusal === "folder-full" || refusal === "trash-unavailable")) {
        const left = new Set(remaining.map(([item]) => item));
        acting = before.filter((item) => left.has(item.path));
        versions = acting.map((item) => remaining.find(([name]) => name === item.path)![1]);
        unavailable = refusal === "trash-unavailable";
        change = "delete";
        changeError = "";
        changeOpen = true;
      } else {
        showToast("error", t("files-delete"), describe(new ApiFailure(409, refusal, "")));
      }
    } catch (e) {
      showToast("error", t("files-delete"), describe(e));
      if (request === generation) await refresh();
    } finally { busy = false; }
  }

  let sharesError = $state("");
  let checking = $state(false);
  let sharesRetry: ReturnType<typeof setTimeout> | undefined;
  const first = (all: FileShare[]) => (initialShare ? all.find((s) => s.name === initialShare) : (all.find((s) => !s.unavailable) ?? all[0]));
  /** Where someone was in this tab when the page was loaded again. */
  const PLACE = "enzimos-files-place";
  type Place = { account: string; share: string; path: string; snapshot: FileSnapshot | null; bin: boolean; inside: boolean; order: FileOrder };
  let kept: Place | undefined;
  try {
    const last: Place | null = JSON.parse(sessionStorage.getItem(PLACE) ?? "null");
    // svelte-ignore state_referenced_locally
    if (last?.account === account && !initialShare) kept = last;
  } catch {}
  $effect(() => {
    if (!shares || !share) return;
    const place: Place = { account, share, path, snapshot, bin: binOpen, inside, order };
    try { sessionStorage.setItem(PLACE, JSON.stringify(place)); } catch {}
  });
  onDestroy(() => {
    try { sessionStorage.removeItem(PLACE); } catch {}
  });
  async function openKept({ snapshot: version, bin, ...place }: Place, known: boolean) {
    kept = undefined;
    ({ share, path, inside, order } = place);
    snapshot = version;
    if (!known) error = t("files-share-gone");
    else if (bin) await Promise.all([load(), showDeleted()]);
    else await load();
  }
  async function loadShares() {
    clearTimeout(sharesRetry);
    try {
      const all = await api.shares();
      sharesError = "";
      checking = false;
      if (gone) return;
      const start = kept ? all.find((s) => s.name === kept!.share) : first(all);
      if (!start && all.some((s) => s.incomplete)) {
        checking = true;
        sharesRetry = setTimeout(loadShares, 5000);
        return;
      }
      shares = start || kept ? all : [];
      if (kept) return await openKept(kept, !!start);
      if (!start) return;
      inside = all.length === 1 || !!initialShare;
      share = start.name;
      snapshot = initialSnapshot ?? null;
      await load();
    } catch (e) {
      checking = e instanceof ApiFailure && e.code === "shares-checking";
      sharesError = checking ? "" : describe(e);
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
  /** The last list asked for, until something changes what it holds. */
  let asked = "";
  /** Lists the open folder and then chooses the entries named in `keep`. */
  async function load(keep?: string[]) {
    const request = ++generation;
    const question = (asked = wanted);
    clearSelection();
    error = "";
    try {
      let result = await api.list(share, path, snapshot?.name, undefined, order);
      while (keep?.length && result.next && !result.entries.some((e) => e.name === keep[0])) {
        const more = await api.list(share, path, snapshot?.name, result.next, { ...order, limit: 2000 });
        if (request !== generation || more.next === result.next) return;
        result = { ...more, entries: [...result.entries, ...more.entries], unread: (result.unread ?? 0) + (more.unread ?? 0) };
      }
      if (request !== generation) return;
      loaded = { wanted: question, page: result };
      if (clipboard && !pasting) {
        await tick();
        if (document.activeElement === document.body) void focusStrip();
      }
      if (!keep || finding) return;
      selected = items.filter((item) => keep.includes(item.name));
      if (selected.length) {
        at = anchor = keyOf(selected[0]);
        await focusRow(at);
      }
    } catch (e) {
      if (request !== generation) return;
      error = absent ? t("files-share-gone") : path && !snapshot && e instanceof ApiFailure && e.code === "not-found" ? t("files-folder-gone") : describe(e);
      loaded = null;
      if (e instanceof ApiFailure && ["pool-not-answering", "share-paused", "not-found"].includes(e.code)) void refreshShares();
    }
  }
  /** Files here changed, so the folder is listed again now or when the search is closed. */
  async function refresh(keep?: string[]) {
    if (!finding) return load(keep);
    generation++;
    asked = "";
    loaded = null;
    searches++;
  }
  function sortBy(sort: NonNullable<FileOrder["sort"]>) {
    order = { sort, down: order.sort === sort ? !order.down : sort !== "name" };
    if (!finding) void load();
  }
  function onVisible(node: HTMLElement, more: () => void) {
    const observer = new IntersectionObserver(([entry]) => {
      if (entry.isIntersecting) more();
    }, { rootMargin: "400px" });
    observer.observe(node);
    return { destroy: () => observer.disconnect() };
  }

  let pendingPage: FileListing | null = null;
  async function moreEntries() {
    const page = listing;
    if (!page?.next || pendingPage === page) return;
    pendingPage = page;
    try {
      const result = await api.list(share, path, snapshot?.name, page.next, order);
      if (page !== listing) return;
      const seen = new Set(page.entries.map((e) => e.name));
      loaded = { wanted, page: { ...page, entries: [...page.entries, ...result.entries.filter((e) => !seen.has(e.name))], next: result.next, unread: (page.unread ?? 0) + (result.unread ?? 0) } };
    } catch (e) {
      if (page === listing) error = describe(e);
    } finally {
      if (pendingPage === page) pendingPage = null;
    }
  }

  function open(nextShare: string, nextPath: string, keep?: string[]) {
    binOpen = false;
    inside = true;
    if (nextShare !== share || (finding && scope === "all")) snapshot = null;
    query = "";
    share = nextShare;
    path = nextPath;
    void load(keep);
  }
  function back() {
    if (binOpen) open(share, path);
    else if (path) open(share, crumbs.slice(0, -1).join("/"), [crumbs.at(-1)!]);
    else inside = false;
  }

  function activate(item: Item) {
    if (item.kind === "folder") open(item.share, item.path);
    else if (kindOf(item) === "file") save(item);
    else show(item);
  }
  function save(item: Item, from = version) {
    const folder = item.kind === "folder";
    const a = document.createElement("a");
    a.href = folder ? api.archive(item.share, item.path, from?.name) : api.url(item.share, item.path, { snapshot: from?.name });
    a.download = folder ? item.name + ".zip" : item.name;
    a.click();
  }
  async function downloadSelection() {
    if (one) return save(one);
    const [from, names] = [folderOf(selected[0]), selected.map((item) => item.name)];
    const target = selected[0].share;
    try {
      if (tooLarge({ path: from, names, snapshot: version?.name })) {
        showToast("error", t("files-selection-bytes"));
        return;
      }
      const { ticket } = await api.prepareSelection(target, from, names, version?.name);
      const a = document.createElement("a");
      a.href = api.selection(target, ticket);
      a.download = `${from.split("/").pop() || shareNamed(target)}.zip`;
      a.click();
    } catch (e) {
      showToast("error", t("files-download"), describe(e));
    }
  }

  let previewing = $state.raw<{ item: Item; version: FileSnapshot | null } | null>(null);
  let previewOpen = $state(false);
  function show(item: Item) {
    previewing = { item, version };
    previewOpen = true;
  }

  type Change = "mkdir" | "rename" | "delete" | "restore";
  let change = $state<Change | null>(null);
  const changeIcon: Record<Change, string> = { mkdir: "folder-plus", rename: "pencil", delete: "trash-2", restore: "history" };
  let changeOpen = $state(false);
  let acting = $state.raw<Item[]>([]);
  let actingIn = $state.raw<FileSnapshot | null>(null);
  let newName = $state("");
  let busy = $state(false);
  let progress = $state("");
  let changeError = $state("");
  function start(next: Change) {
    if (selecting || busy || (tooMany && next !== "mkdir")) return;
    versions = undefined;
    const permanent = !finding && !!listing?.networkDeleted && (path === listing.networkDeleted || path.startsWith(listing.networkDeleted + "/"));
    if (next === "delete" && !permanent) {
      void discardSelection();
      return;
    }
    acting = tops(selected);
    actingIn = version;
    change = next;
    changeError = "";
    newName = next === "rename" ? selected[0].name : "";
    changeOpen = true;
  }
  let activeJob = $state<{ share: string; job: string } | null>(null);
  async function cancelJob() {
    if (!activeJob) return;
    try {
      await api.cancelRestore(activeJob.share, activeJob.job);
    } catch (e) {
      changeError = describe(e);
    }
  }
  let omissionsOpen = $state(false);
  let omitted = $state<string[]>([]);
  let metadataSkipped = $state<string[]>([]);

  async function follow(job: "copy" | "restore", target: string, begun: ReturnType<FilesApi["restore"]>) {
    let result = await begun;
    while ("job" in result) {
      activeJob = { share: target, job: result.job };
      progress = t(`files-${job}-progress`, { count: result.files ?? 0, size: bytes(result.bytes ?? 0) });
      await new Promise((resolve) => setTimeout(resolve, 500));
      const id = result.job;
      result = await keepAsking(() => api.restoreStatus(target, id));
    }
    omitted = result.omitted ?? [];
    metadataSkipped = result.metadataSkipped ?? [];
    omissionsOpen = !!(omitted.length || metadataSkipped.length);
    return result.restored;
  }

  async function confirm() {
    const c = change;
    if (!c) return;
    busy = true;
    changeError = "";
    const target = acting[0]?.share ?? share;
    const paths = acting.map((item) => item.path);
    let keep: string[] | undefined;
    try {
      if (tooLarge({ paths, snapshot: actingIn?.name, background: true })) {
        changeError = t("files-selection-bytes");
        return;
      }
      if (c === "mkdir") await api.mkdir(share, path, newName.trim());
      if (c === "rename") await api.rename(target, paths[0], newName.trim());
      if (c === "mkdir" || c === "rename") keep = [newName.trim()];
      if (c === "delete") await api.remove(target, paths, versions);
      if (c === "restore" && actingIn) {
        const restored = await follow("restore", target, api.restore(target, actingIn.name, paths));
        if (!omissionsOpen) showToast("success", t("files-restored", { count: restored.length }), restored.join(", "));
        changeOpen = false;
        if (share !== target) return;
        snapshot = null;
      } else {
        showToast("success", t(`files-${c}-done`, { count: paths.length }));
      }
      changeOpen = false;
      await refresh(keep);
    } catch (e) {
      if (c === "delete") {
        changeOpen = false;
        showToast("error", t("files-delete"), describe(e));
        await refresh();
      } else {
        changeError = describe(e);
      }
    } finally {
      activeJob = null;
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

  const destinations = $derived((shares ?? []).filter((s) => editable(s) && s.restore !== false));
  let clipboard = $state.raw<{ items: Item[]; cut: boolean } | null>(null);
  let pasting = $state(false);
  function keep(cut: boolean) {
    if (busy) return;
    clipboard = { items: tops(selected), cut };
    clearSelection();
    at = anchor = "";
    void focusStrip();
  }
  let strip = $state<HTMLElement>();
  /** After the menu or dialog that started this has given its focus back. */
  async function focusStrip() {
    await new Promise((done) => setTimeout(done));
    strip?.focus({ preventScroll: true });
  }
  async function forgetClipboard() {
    const first = clipboard && keyOf(clipboard.items[0]);
    clipboard = null;
    if (first && places.has(first)) at = anchor = first;
    await focusList();
  }
  async function focusList() {
    await tick();
    (grid?.querySelector<HTMLElement>('.entry[tabindex="0"]') ?? root?.querySelector<HTMLElement>(".crumbs .here"))?.focus({ preventScroll: true });
  }
  const from = $derived(clipboard?.items[0].share ?? "");
  const elsewhere = $derived(!!clipboard?.cut && !finding && from !== share);
  const fitting = $derived(!!clipboard && writable && !binOpen && fits(clipboard.items, share, path, clipboard.cut));
  const inItself = $derived(!!clipboard && !finding && within(clipboard.items, share, path));
  const canPaste = $derived(fitting && !elsewhere && (clipboard!.cut || destinations.some((s) => s.name === share)));
  const canCopyInstead = $derived(fitting && elsewhere && destinations.some((s) => s.name === share));
  async function paste(cut = clipboard?.cut) {
    if (!clipboard || busy || !(cut === clipboard.cut ? canPaste : canCopyInstead)) return;
    const [target, to, source] = [share, path, from];
    const pasted = clipboard.items;
    const names = pasted.map((item) => item.name);
    const paths = pasted.map((item) => item.path);
    const twice = repeated(names);
    if (twice !== undefined) {
      showToast("error", t("files-paste-same-name", { name: twice }));
      return;
    }
    const was = pasted.map((item): [number, number] => [item.size, item.modified]);
    if (tooLarge({ from: source, paths, to, was })) {
      showToast("error", t("files-selection-bytes"));
      return;
    }
    const arrived = () => share === target && path === to;
    const here = () => arrived() || (cut && share === source && pasted.some((item) => folderOf(item) === path));
    busy = pasting = true;
    void focusStrip();
    try {
      const { moved, error: refusal } = cut ? await api.move(source, paths, to, was) : { moved: 0 };
      const made = cut ? names : (await follow("copy", target, api.copy(source, paths, target, to))).map((name) => name.split("/").pop()!);
      if (refusal) {
        clipboard = { items: pasted.slice(moved), cut: true };
        showToast("error", t("files-move-partly", { done: moved, count: paths.length }), describe(new ApiFailure(409, refusal, "")));
        if (here()) await refresh();
        return;
      }
      clipboard = null;
      if (cut || !omissionsOpen) showToast("success", t(cut ? "files-move-done" : "files-copy-done", { count: paths.length }));
      if (here()) await refresh(arrived() ? made : undefined);
    } catch (e) {
      showToast("error", t(cut ? "files-move" : "copy"), describe(e));
      if (here()) await refresh();
    } finally {
      activeJob = null;
      progress = "";
      busy = pasting = false;
      await tick();
      if (document.activeElement === document.body) void focusList();
    }
  }

  let snapshots = $state<FileSnapshot[] | null>(null);
  let snapshotError = $state("");
  let snapshotsOpen = $state(false);
  let versionsOf = $state.raw<{ share: string; path: string; name?: string }>({ share: "", path: "" });
  async function chooseSnapshot(item?: Item) {
    versionsOf = item ? { share: item.share, path: folderOf(item), name: item.name } : { share, path };
    snapshots = null;
    snapshotError = "";
    snapshotsOpen = true;
    const wanted = versionsOf;
    try {
      const all = (await api.snapshots(wanted.share)).sort((a, b) => b.createdAt - a.createdAt);
      if (wanted === versionsOf) snapshots = all;
    } catch (e) {
      if (wanted === versionsOf) snapshotError = describe(e);
    }
  }
  async function useSnapshot(s: FileSnapshot | null) {
    snapshotsOpen = false;
    const { share: target, path: folder, name } = s ? versionsOf : { share, path, name: undefined };
    query = "";
    binOpen = false;
    inside = true;
    share = target;
    path = folder;
    snapshot = s;
    await load(name ? [name] : undefined);
    // The folder may not have existed yet, or no longer does.
    if (error && path && path === folder && snapshot === s && !finding) {
      path = "";
      await load();
    }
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
    let now = await api.shares().catch(() => null);
    if (gone || !now || !shares) return;
    // A folder the server doesn't know about right now isn't gone.
    if (now.some((s) => s.incomplete)) {
      const listed = new Set(now.map((s) => s.name));
      now = [...now, ...shares.filter((s) => !listed.has(s.name)).map((s) => ({ ...s, unavailable: true, paused: true }))];
    }
    const lost = !!current && !now.some((s) => s.name === share);
    const back = absent && now.some((s) => s.name === share);
    shares = now;
    if (lost) {
      generation++;
      binOpen = false;
      loaded = null;
      asked = "";
      error = t("files-share-gone");
      if (scope === "here") query = "";
      if (!finding) clearSelection();
    } else if (back) {
      error = asked = "";
      if (!finding) await load();
    }
  }
  const silent = $derived(absent || !!shares?.some((s) => s.unavailable || s.incomplete));
  /** A folder can come back read-only and accept changes a little later. */
  let settling = $state(false);
  $effect(() => {
    if (silent) settling = true;
    else if (settling) {
      const timer = setTimeout(() => (settling = false), 120_000);
      return () => clearTimeout(timer);
    }
  });
  $effect(() => {
    if (!silent && !settling) return;
    const timer = setInterval(refreshShares, 3000);
    return () => clearInterval(timer);
  });
  /** The open share while its disks are silent. It is listed again once they answer. */
  let awaited = "";
  $effect(() => {
    if (current?.unavailable) awaited = share;
    else if (current && awaited) {
      const back = awaited === share;
      awaited = "";
      if (back && untrack(() => error && !finding)) untrack(() => void load());
    }
  });
  /** The open folder was listed before it accepted changes, or stopped doing so. */
  $effect(() => {
    const now = current;
    if (!now || now.unavailable) return;
    untrack(() => {
      if (!listing || snapshot || finding || binOpen || busy || listing.writable === editable(now)) return;
      void load(selected.map((item) => item.name));
    });
  });
  async function folderRestored() {
    await refreshShares();
    snapshot = null;
    await refresh();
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

  const where = (item: Item) => [shareNamed(item.share), ...folderOf(item).split("/")].filter(Boolean).join(" › ");
  const changed = (item: Item) => (version ? when(item.modified) : relativeTime(item.modified));

  const sameShare = $derived(selected.every((item) => item.share === selected[0].share));
  const sameFolder = $derived(sameShare && selected.every((item) => folderOf(item) === folderOf(selected[0])));
  const actions = $derived.by((): Action[] => {
    if (!selected.length || selecting) return [];
    const home = shares?.find((s) => s.name === selected[0].share);
    const kind = one && kindOf(one);
    const edit = sameShare && !version && !tooMany && (finding ? editable(home) : writable);
    const list: (Action | false | undefined)[] = [
      one && kind === "folder" && { id: "open", label: t("files-open"), icon: "folder-open", key: t("files-key-enter"), run: () => activate(one) },
      one && kind !== "folder" && kind !== "file" && { id: "preview", label: t("files-preview"), icon: "eye", key: t("files-key-space"), run: () => show(one) },
      one && finding && { id: "show", label: t("files-show-in-folder"), icon: "folder", run: () => open(one.share, folderOf(one), [one.name]) },
      sameFolder && selected.length <= 100_000 && { id: "download", label: t(one && kind !== "folder" ? "files-download" : "files-download-zip"), icon: "download", run: downloadSelection },
      sameShare && !!version && !tooMany && (home?.level === "write" || home?.restore) && { id: "restore", label: t("files-restore"), icon: "rotate-ccw", run: () => start("restore") },
      one && edit && { id: "rename", label: t("files-rename"), icon: "pencil", key: "F2", run: () => start("rename") },
      sameShare && !version && !tooMany && destinations.length > 0 && { id: "copy", label: t("copy"), icon: "copy", key: shortcut("C"), run: () => keep(false) },
      edit && { id: "move", label: t("files-move"), icon: "folder-input", key: shortcut("X"), run: () => keep(true) },
      one && !version && home?.snapshots && { id: "versions", label: t("files-snapshots"), icon: "history", run: () => void chooseSnapshot(one) },
      edit && { id: "delete", label: t("files-delete"), icon: "trash-2", key: deleteKey, danger: true, run: () => start("delete") },
    ];
    return list.filter((action) => !!action);
  });
  function act(id: string) {
    const action = actions.find((a) => a.id === id);
    action?.run();
    return !!action;
  }
  const sorts = $derived(
    (["name", "size", "modified"] as const).map((sort): Action => ({ id: sort, label: t(`files-sort-${sort}`), icon: order.sort === sort ? "check" : undefined, run: () => sortBy(sort) })),
  );
  const uploads = $derived<Action[]>([
    { id: "files", label: t("files-upload-files"), icon: "file", run: () => picker?.click() },
    { id: "folder", label: t("files-upload-folder"), icon: "folder", run: () => folderPicker?.click() },
  ]);
  const extras = $derived([
    ...(writable && !finding && !selecting ? [{ id: "mkdir", label: t("files-new-folder"), icon: "folder-plus", run: () => start("mkdir") }] : []),
    { id: "all", label: t("files-select-all"), icon: "check-check", run: selectAll },
    ...sorts,
    ...(finding ? [] : sharePlaces()),
  ]);
  function sharePlaces(): Action[] {
    return [
      ...(current?.snapshots ? [{ id: "versions", label: t("files-snapshots"), icon: "history", run: () => void chooseSnapshot() }] : []),
      ...(editable(current) ? [{ id: "bin", label: t("files-recent"), icon: "trash-2", run: showDeleted }] : []),
    ];
  }

  let menu = $state.raw<{ x: number; y: number; label: string; kind: "item" | "upload" | "extras" } | null>(null);
  let sheet = $state<HTMLDialogElement>();
  let sheetOpen = $state(false);
  let lasting = false;
  function openSheet(stay = false) {
    lasting = stay;
    sheetOpen = true;
    sheet?.showModal();
  }
  function closeSheet() {
    sheetOpen = false;
    if (!lasting) clearSelection();
  }
  const touched = (e: MouseEvent) => (e as PointerEvent).pointerType === "touch";
  // The details opened by the first click can take the place of the row, so the second click counts wherever it lands.
  let onRow = false;
  function secondClick(e: MouseEvent) {
    const on = e.target as Element;
    if (e.detail <= 1) onRow = !touched(e) && !e.ctrlKey && !e.metaKey && !!on.closest(".entry") && !on.closest("button, label");
    else if (onRow) {
      e.preventDefault();
      e.stopPropagation();
      if (e.detail === 2 && one) activate(one);
    }
  }
  function click(e: MouseEvent, item: Item) {
    if ((e.target as Element).closest("button, label")) return;
    if (touched(e)) {
      if (!wide.current && selected.length) toggle(item);
      else if (item.kind === "folder") open(item.share, item.path);
      else {
        pick(item);
        if (!wide.current) openSheet();
      }
    } else if (e.ctrlKey || e.metaKey) toggle(item);
    else if (e.shiftKey) pickTo(item);
    else pick(item);
  }
  function showMenu(e: MouseEvent, item: Item, button?: HTMLElement) {
    e.preventDefault();
    const several = chosen.has(keyOf(item));
    if (!several) pick(item);
    if (!wide.current && (touched(e) || button)) return openSheet(several);
    const box = (button ?? (e.currentTarget as HTMLElement)).getBoundingClientRect();
    const [x, y] = button || !(e.clientX || e.clientY) ? [button ? box.right - 220 : box.left + 40, box.bottom] : [e.clientX, e.clientY];
    menu = { x, y, label: t("files-actions"), kind: "item" };
  }
  function below(e: MouseEvent, kind: "upload" | "extras") {
    const box = (e.currentTarget as HTMLElement).getBoundingClientRect();
    menu = { x: box.right - 220, y: box.bottom + 4, label: t(kind === "upload" ? "files-upload" : "vm-more-actions"), kind };
  }

  function onKeyDown(e: KeyboardEvent) {
    if (e.defaultPrevented || e.isComposing || menu || document.querySelector("dialog[open]")) return;
    const target = e.target as HTMLElement;
    if (target !== document.body && !root?.contains(target)) return;
    if (target.closest('input:not([type="checkbox"]), textarea, select, [contenteditable]')) {
      if (finding && e.key === "ArrowDown" && step(e)) e.preventDefault();
      return;
    }
    if (binOpen) return;
    if (isDelete(e)) {
      if (act("delete")) e.preventDefault();
    } else if ((e.ctrlKey || e.metaKey) && !e.altKey && !e.shiftKey) {
      const letter = /^[a-z]$/i.test(e.key) ? e.key.toLowerCase() : e.code.replace("Key", "").toLowerCase();
      if (letter === "a") void selectAll();
      else if (letter === "c" && !getSelection()?.toString()) act("copy");
      else if (letter === "x") act("move");
      else if (letter === "v") void paste();
      else return;
      e.preventDefault();
    } else if (e.ctrlKey || e.metaKey || e.altKey) {
      return;
    } else if (e.key === "F2") {
      if (act("rename")) e.preventDefault();
    } else if (e.key === "Escape") {
      if (selected.length) clearSelection();
      else if (clipboard && !busy) void forgetClipboard();
    } else if (target === document.body || grid?.contains(target) || strip?.contains(target)) {
      const onControl = target.closest("button, a, input");
      const row = selected.length ? one : items[Number(target.dataset.row ?? -1)];
      if (e.key === "Enter" && row && !onControl) activate(row);
      else if (e.key === " " && one && one.kind !== "folder" && !onControl) show(one);
      else if (!step(e)) return;
      e.preventDefault();
    }
  }

  let picker = $state<HTMLInputElement>();
  let folderPicker = $state<HTMLInputElement>();
  let dragging = $state(false);
  let uploading = $state(false);
  let active = $state("");
  let fraction = $state(0);
  let failures = $state<{name:string; reason:string}[]>([]);

  askBeforeLeaving(() => (uploading ? { title: t("leave-upload-title"), text: t("leave-upload-text"), confirm: t("leave-page") } : null));
  // None of this comes back when the page is loaded again.
  $effect(() => {
    if (selected.length || clipboard || failures.length) return holdPage();
  });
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
      if (into.share === share && into.path === path && !snapshot) await refresh();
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
    if (absent && !finding) showToast("error", share, t("files-share-gone"));
    else if (event.dataTransfer?.files.length) void upload(event.dataTransfer);
  }

  $effect(() => {
    if (!initialPreview || !listing) return;
    untrack(() => {
      const first = items.find((item) => kindOf(item) === "image");
      if (initialPreview === "preview" && first) show(first);
      if (initialPreview === "snapshots") void chooseSnapshot();
      if (initialPreview === "delete" && items[0] && !undo) {
        pick(items[0]);
        start("delete");
      }
    });
  });
  let shown: typeof target;
  $effect(() => {
    if (!target || target === shown || !shares) return;
    shown = target;
    const { share: name, view } = target;
    untrack(() => {
      const known = shares!.find((s) => s.name === name);
      if (!known) return;
      if (share !== name || path || snapshot || binOpen || finding) open(name, "");
      if (view === "deleted" && editable(known)) void showDeleted();
      if (view === "snapshots" && known.snapshots) void chooseSnapshot();
    });
  });
  onAssistantChange(() => void refreshShares());
</script>

<svelte:window onkeydown={onKeyDown} />

{#snippet heading()}
  <h1>{t("files-title")}</h1>
  <SearchField placeholder={t("files-search")} bind:value={() => query, search} />
{/snippet}

{#snippet details()}
  <FileDetails {api} items={selected} {actions} snapshot={version?.name} mixed={!sameFolder} {where} {changed} note={version ? comparison : undefined} />
{/snippet}

<div class="files" bind:this={root}>
  <SplitView label={t("files-title")} open={inside || finding} width="236px">
    {#snippet switcher()}<div class="phone-head">{@render heading()}</div>{/snippet}
    {#snippet list()}
      <div class="side">
        <div class="side-head">{@render heading()}</div>
        <nav class="places" aria-label={t("shares-title")}>
          {#each shares ?? [] as s (s.name)}
            {@const here = s.name === share && !(finding && scope === "all")}
            <button type="button" class="place" class:on={here && !binOpen} aria-current={here ? "true" : undefined} onclick={() => open(s.name, "")}>
              <Icon name="folder" size={17} />
              <span><strong>{shareLabel(s)}</strong><small>{t(s.paused ? "files-paused" : s.unavailable ? "files-not-answering" : editable(s) ? "files-can-edit" : "files-view-only")}</small></span>
            </button>
            {#if s.name === share}
              {#each sharePlaces() as place (place.id)}
                <button type="button" class="place sub" class:on={here && binOpen && place.id === "bin"} disabled={busy} onclick={place.run}><Icon name={place.icon!} size={15} />{place.label}</button>
              {/each}
            {/if}
          {/each}
        </nav>
      </div>
    {/snippet}

    <div class="finder" class:detail={wide.current && selected.length > 0} role="presentation" onclickcapture={secondClick}>
      <!-- svelte-ignore a11y_no_static_element_interactions -->
      <div class="middle" class:dragging
        ondragover={(e) => { if (!e.dataTransfer?.types.includes("Files")) return; e.preventDefault(); dragging = writable && !binOpen && !selecting && !uploading; }}
        ondragleave={(e) => { if (!e.currentTarget.contains(e.relatedTarget as Node | null)) dragging = false; }}
        ondrop={drop}>
        {#if !shares}
          {#if sharesError}
            <Row icon="triangle-alert" title={t("files-shares-unknown")} subtitle={sharesError}>
              {#snippet trailing()}<Button onclick={loadShares}>{t("ui-pools-retry")}</Button>{/snippet}
            </Row>
          {:else}<p class="wait" role="status">{t(checking ? "files-shares-checking" : "loading")}</p>{/if}
        {:else if !shares.length && !share}
          <Row icon="folder-lock" title={t("files-no-shares")} subtitle={t("files-no-shares-hint")} />
        {:else if binOpen}
          <div class="tools deleted">
            <IconButton icon="chevron-left" label={t("change-back")} onclick={back} />
            <h2>{t("files-recent")}</h2>
            <Select label={t("shares-title")} bind:value={() => share, switchDeleted} disabled={busy}
              options={[
                ...(!editable(current) ? [{ value: share, label: shareNamed(share), disabled: true }] : []),
                ...shares.filter(editable).map((s) => ({ value: s.name, label: shareLabel(s) })),
              ]} />
          </div>
          <p class="note">{t("files-kept")}{keptNetwork ? " " + keptNetwork : ""}</p>
          <div class="scroll">
            {#if listing?.networkDeleted}
              <Row icon="network" title={t("files-recycle-bin-hint")} onclick={() => open(share, listing!.networkDeleted!)} />
            {/if}
            {#if binError}
              <p class="error" role="alert">{binError}</p>
            {:else if !removed}
              <p class="wait" role="status">{t("loading")}</p>
            {:else if !removed.items.length && removed.more}
              <p class="empty">{t("files-bin-unlisted")}</p>
            {:else if !removed.items.length && !listing?.networkDeleted}
              <p class="empty">{t(removed.everyone ? "files-bin-empty" : "files-bin-empty-own")}</p>
            {:else}
              {#each removed.items as item (item.id)}
                <Row icon={item.network ? "network" : "file"} title={item.path} subtitle={when(item.deletedAt) + deletedBy(item)}>
                  {#snippet trailing()}
                    <Button disabled={busy} onclick={() => recover([item.id])}>{t("files-restore")}</Button>
                    <Button disabled={busy} variant="destructive" onclick={() => { purge = item; purgeOpen = true; }}>{t("files-erase")}</Button>
                  {/snippet}
                </Row>
              {/each}
              {#if removed.more}<p class="note">{t("files-bin-more")}</p>{/if}
            {/if}
          </div>
        {:else}
          <div class="tools">
            {#if finding}
              <h2 role="status">{searching && !items.length ? t("files-searching") : t("files-found", { count: items.length })}</h2>
              {#if searching && items.length}<span class="muted">{t("files-searching")}</span>{/if}
              <span class="grow"></span>
              <Segmented label={t("files-scope")} bind:value={scope} options={[{ value: "all", label: t("files-scope-all") }, { value: "here", label: crumbs.at(-1) ?? shareLabel(current, share) }]} />
            {:else}
              <span class="phone"><IconButton icon="chevron-left" label={t("change-back")} onclick={back} /></span>
              <h2 class="phone">{crumbs.at(-1) ?? shareLabel(current, share)}</h2>
              <nav class="crumbs" aria-label={t("files-location")}>
                <button type="button" class:here={!crumbs.length} onclick={() => open(share, "")}>{shareLabel(current, share)}</button>
                {#each crumbs as crumb, i (i)}
                  {#if i >= crumbs.length - 2 || i === crumbs.length - 3}
                    <Icon name="chevron-right" size={13} />
                    <button type="button" class:here={i === crumbs.length - 1} title={crumb} onclick={() => open(share, crumbs.slice(0, i + 1).join("/"))}>{i === crumbs.length - 3 && i > 0 ? "…" : crumb}</button>
                  {/if}
                {/each}
              </nav>
              <span class="grow"></span>
              {#if writable}
                <span class="desk"><Button icon="folder-plus" disabled={selecting} onclick={() => start("mkdir")}>{t("files-new-folder")}</Button></span>
                <span class="phone"><IconButton icon="folder-plus" label={t("files-new-folder")} disabled={selecting} onclick={() => start("mkdir")} /></span>
                <Button variant="primary" icon="upload" disabled={selecting || uploading} onclick={(e) => below(e, "upload")}>{t("files-upload")}</Button>
                <input class="hidden" type="file" webkitdirectory multiple bind:this={folderPicker} onchange={(e) => choose(e.currentTarget)} />
                <input class="hidden" type="file" multiple bind:this={picker} onchange={(e) => choose(e.currentTarget)} />
              {:else if listing && !snapshot}
                <span class="muted">{t("files-view-only")}</span>
              {/if}
            {/if}
            <span class="phone"><IconButton icon="ellipsis" label={t("vm-more-actions")} onclick={(e) => below(e, "extras")} /></span>
          </div>

          {#if clipboard}
            {@const count = clipboard.items.length}
            <div class="strip" role="group" aria-label={t(clipboard.cut ? "files-move" : "copy")} tabindex="-1" bind:this={strip}>
              <Icon name={clipboard.cut ? "folder-input" : "copy"} size={15} />
              {#if pasting}
                <span role="status">{progress || t("loading")}</span>
                {#if activeJob}<Button onclick={cancelJob}>{t("cancel")}</Button>{/if}
              {:else}
                <span role="status">
                  {t(clipboard.cut ? "files-moving" : "files-copying", { count, name: clipboard.items[0].name })}
                  {inItself ? t("files-paste-inside") : elsewhere ? t("files-move-within", { share: shareNamed(from) }) : t("files-paste-hint")}
                </span>
                <Button variant="ghost" onclick={forgetClipboard}>{t("cancel")}</Button>
                {#if elsewhere}
                  <Button variant="primary" disabled={busy || !canCopyInstead} onclick={() => paste(false)}>{t("files-copy-confirm")}</Button>
                {:else}
                  <Button variant="primary" disabled={busy || !canPaste} onclick={() => paste()}>{t(clipboard.cut ? "files-move-confirm" : among(clipboard.items, share, path) ? "files-duplicate-confirm" : "files-copy-confirm")}</Button>
                {/if}
              {/if}
            </div>
          {/if}
          {#if !finding && current?.interrupted && !folderRestore}
            <div class="strip warning">
              <Icon name="triangle-alert" size={16} />
              <span>{t("files-restore-interrupted")}</span>
              <Button variant="ghost" onclick={dismissRestore}>{t("files-restore-dismiss")}</Button>
              <Button onclick={continueRestore}>{t("files-restore-continue")}</Button>
            </div>
          {/if}
          {#if version}
            {@const from = version}
            <div class="strip warning">
              <Icon name="history" size={16} />
              <span>{t("files-in-snapshot", { when: when(version.createdAt) })}</span>
              <Button variant="ghost" onclick={() => useSnapshot(null)}>{t("files-back-to-now")}</Button>
              <Button variant="ghost" onclick={() => chooseSnapshot()}>{t("files-other-snapshot")}</Button>
              {#if !finding && (current?.level === "write" || current?.restore)}
                <Button onclick={() => restoreFolder(from, path)}>{path ? t("files-restore-folder") : t("files-restore-share")}</Button>
              {/if}
            </div>
          {/if}
          {#if uploading || failures.length}
            <section class="uploads" aria-label={uploading ? t("files-uploads") : t("files-upload-stopped")}>
              {#if uploading}
                <Row icon="upload" title={active || t("loading")} subtitle={`${Math.floor(fraction * 100)}%`}>
                  {#snippet trailing()}<Button onclick={() => uploadController?.abort()}>{t("cancel")}</Button>{/snippet}
                </Row>
              {/if}
              {#each failures as failure, index}
                <Row icon="triangle-alert" title={failure.name} subtitle={failure.reason}>
                  {#snippet trailing()}
                    {#if index === 0 && !uploading}
                      <Button variant="ghost" onclick={() => { failures = []; retry = null; }}>{t("close")}</Button>
                      {#if retry}<Button onclick={retryUpload}>{t("files-upload-retry")}</Button>{/if}
                    {/if}
                  {/snippet}
                </Row>
              {/each}
            </section>
          {/if}

          {#if tooMany}<p class="note" role="status">{t("files-selection-limit")}</p>{/if}
          {#if unread}
            <div class="strip warning" role="status"><Icon name="triangle-alert" size={16} /><span>{t("files-unread", { count: unread })}</span></div>
          {/if}
          {#if finding ? searchError : error}
            <p class="error" role="alert">{finding ? searchError : error}</p>
            <Button onclick={() => refresh()}>{t("ui-pools-retry")}</Button>
          {:else if !waiting && !items.length && !unread}
            <p class="empty">{finding ? t("files-nothing-found", { query: query.trim() }) : writable ? t("files-empty-writable") : t("files-empty")}</p>
          {/if}
          {#if finding && !searching}
            {@const [more, unfinished] = [partsWith("more"), partsWith("unfinished")]}
            {#if more.length}<p class="note" role="status">{t("files-search-more", { shares: named(more), count: more[0].entries.length })}</p>{/if}
            {#if unfinished.length}<p class="note" role="status">{t("files-search-unfinished", { shares: named(unfinished) })} <Button onclick={() => searches++}>{t("ui-pools-retry")}</Button></p>{/if}
          {/if}
          <div class="scroll" class:compact={wide.current && selected.length > 0} class:touch-bar={!wide.current && selected.length > 0} class:two-line={finding || !!version} class:dated={!!version}>
            {#if items.length || waiting}
              <div role="grid" tabindex="-1" aria-multiselectable="true" aria-label={t("files-title")} aria-rowcount={finding || !listing?.next ? items.length + 1 : -1} bind:this={grid}>
                <div class="head" role="row">
                  <span role="columnheader"><label class="check"><input type="checkbox" aria-label={t("files-select-all")} disabled={selecting || !items.length} indeterminate={!allSelected && selected.length > 0} checked={allSelected} onchange={(e) => { const all = allSelected; e.currentTarget.checked = all; if (all) clearSelection(); else void selectAll(); }} /></label></span>
                  {#each [["name", "files-name"], ["size", "files-size"], ["modified", "files-changed"]] as const as [sort, label] (sort)}
                    <span class={sort} role="columnheader" aria-sort={order.sort === sort ? (order.down ? "descending" : "ascending") : "none"}>
                      <button type="button" class:up={!order.down} onclick={() => sortBy(sort)}>{t(label)}{#if order.sort === sort}<Icon name="chevron-down" size={12} />{/if}</button>
                    </span>
                  {/each}
                  <span role="columnheader" class="more-head" aria-label={t("files-actions")}></span>
                </div>
                {#each items as item, i (keyOf(item))}
                  {@const key = keyOf(item)}
                  {@const [start, end] = halves(item.name)}
                  {@const kind = kindOf(item)}
                  <div class="entry" class:on={chosen.has(key)} class:cut={clipboard?.cut && clipboard.items.some((other) => keyOf(other) === key)} role="row" aria-selected={chosen.has(key)} data-row={i} tabindex={at === key || (!places.has(at) && i === 0) ? 0 : -1}
                    onclick={(e) => click(e, item)} oncontextmenu={(e) => showMenu(e, item)} onkeydown={() => {}}>
                    <span role="gridcell"><label class="check"><input type="checkbox" tabindex="-1" aria-label={finding ? t("files-select-in", { name: item.name, folder: where(item) }) : t("files-select", { name: item.name })} disabled={selecting} checked={chosen.has(key)} onchange={() => toggle(item)} /></label></span>
                    <span class="name" role="gridcell">
                      <span class="icon" class:folder={kind === "folder"}><Icon name={ICONS[kind]} size={18} /></span>
                      <span class="label">
                        <span class="file" title={item.name}><span>{start}</span>{#if end}<span>{end}</span>{/if}</span>
                        {#if finding}<small>{where(item)}</small>{:else if version}<small>{comparison(item)}</small>{/if}
                        <small class="phone-line">{[kind === "folder" ? "" : bytes(item.size), changed(item)].filter(Boolean).join(" · ")}</small>
                      </span>
                    </span>
                    <span class="size" role="gridcell">{kind === "folder" ? "" : bytes(item.size)}</span>
                    <span class="modified" role="gridcell" title={when(item.modified)}>{changed(item)}</span>
                    <span class="more" role="gridcell"><button type="button" tabindex="-1" aria-label={finding ? t("files-actions-in", { name: item.name, folder: where(item) }) : t("files-actions-for", { name: item.name })} onclick={(e) => showMenu(e, item, e.currentTarget)}><Icon name="ellipsis" size={16} /></button></span>
                  </div>
                {/each}
              </div>
            {/if}
            {#if !finding && waiting}<p class="wait" role="status">{t("loading")}</p>{/if}
            {#if !finding && listing?.next && !error}
              {#key listing.next}
                <div class="next" use:onVisible={moreEntries}><Button onclick={moreEntries}>{t("files-load-more")}</Button></div>
              {/key}
            {/if}
          </div>
        {/if}

        {#if !wide.current && selected.length && !sheetOpen && !binOpen}
          <div class="bar" role="toolbar" aria-label={t("files-actions")}>
            <IconButton icon="x" label={t("files-clear-selection")} onclick={clearSelection} />
            <span class="count">{t("files-selected", { count: selected.length })}</span>
            {#each actions.filter((a) => ["download", "restore", "copy", "move", "delete"].includes(a.id)) as action (action.id)}
              <span class:danger={action.danger}><IconButton icon={action.icon!} label={action.label} onclick={action.run} /></span>
            {/each}
            <IconButton icon="ellipsis" label={t("files-details")} onclick={() => openSheet(true)} />
          </div>
        {/if}
      </div>
      {#if wide.current && selected.length}
        <aside class="info" aria-label={t("files-details")}>{@render details()}</aside>
      {/if}
    </div>
  </SplitView>
</div>

{#if undo}
  {@const last = undo}
  <div class="undo" role="status">
    <Icon name="trash-2" size={16} />
    <span>{t("files-moved-recent")}</span>
    <Button disabled={busy} onclick={() => recover(last.ids, false, last.share)}>{t("net-undo")}</Button>
    <IconButton icon="x" label={t("close")} onclick={() => (undo = undefined)} />
  </div>
{/if}

{#if menu}
  <FileMenu {...menu} actions={menu.kind === "item" ? actions : menu.kind === "upload" ? uploads : extras} onclose={() => (menu = null)} />
{/if}

<!-- svelte-ignore a11y_click_events_have_key_events, a11y_no_noninteractive_element_interactions -->
<dialog class="sheet" aria-label={t("files-details")} bind:this={sheet} onclose={closeSheet}
  onclick={(e) => { if (e.target === sheet || (e.target as Element).closest(".actions button")) sheet?.close(); }}>
  {#if sheetOpen && selected.length}
    <div class="info">
      <span class="close"><IconButton icon="x" filled label={t("close")} onclick={() => sheet?.close()} /></span>
      {@render details()}
    </div>
  {/if}
</dialog>

<Dialog bind:open={omissionsOpen} title={t("files-omissions")}>
  {#if omitted.length}
    <ul>{#each omitted as path, i (i)}<li>{path}</li>{/each}</ul>
  {/if}
  {#if metadataSkipped.length}
    <p>{t("files-missing-attributes")}</p>
    <ul>{#each metadataSkipped as path, i (i)}<li>{path}</li>{/each}</ul>
  {/if}
  {#snippet actions()}
    <Button autofocus onclick={() => (omissionsOpen = false)}>{t("close")}</Button>
  {/snippet}
</Dialog>

<Dialog bind:open={purgeOpen} dismissible={!busy} icon="trash-2" title={t("files-delete-title", { count: 1, name: purge?.path ?? "" })}>
  <p>{purge?.deletedBy ? t("files-erase-other", { name: purge.deletedBy }) : t(purge?.deletedBy === "" ? "files-erase-unknown" : "files-delete-body")}</p>
  {#snippet actions()}
    <Button autofocus disabled={busy} onclick={() => purgeOpen = false}>{t("cancel")}</Button>
    <Button variant="destructive" disabled={busy} onclick={() => purge && recover([purge.id], true)}>{t("files-erase")}</Button>
  {/snippet}
</Dialog>

<Dialog bind:open={previewOpen} title={previewing?.item.name ?? ""} wide>
  {#if previewing}
    {@const { item, version } = previewing}
    <p class="note">{bytes(item.size)} · {when(item.modified)}{version ? " · " + comparison(item) : ""}</p>
    <FilePreview {api} {item} snapshot={version?.name} />
  {/if}
  {#snippet actions()}
    <Button icon="download" onclick={() => previewing && save(previewing.item, previewing.version)}>{t("files-download")}</Button>
    <Button autofocus onclick={() => (previewOpen = false)}>{t("close")}</Button>
  {/snippet}
</Dialog>

<Dialog bind:open={changeOpen} icon={changeIcon[change || "rename"]} dismissible={!busy} title={change ? t(`files-${change}-title`, { count: acting.length, name: acting[0]?.name ?? "" }) : ""}>
  <div class="form">
    {#if change === "mkdir" || change === "rename"}
      <form use:validate={() => !nameOk} onsubmit={(e) => { e.preventDefault(); if (!busy && nameOk) void confirm(); }}>
        <TextField autofocus label={t("files-name")} bind:value={newName} autocomplete="off" error={badName ? t("files-name-bad") : undefined} />
      </form>
    {:else if change}
      {#if change === "delete" && versions}<p>{t(unavailable ? "files-no-bin" : "error-folder-full")}</p>{/if}
      <p>{change === "delete" ? t("files-delete-body") : actingIn ? t("files-restore-body", { when: when(actingIn.createdAt) }) : ""}</p>
      {#if acting.length > 1}<ul>{#each acting.slice(0, 8) as item (item.path)}<li>{item.name}</li>{/each}{#if acting.length > 8}<li>…</li>{/if}</ul>{/if}
    {/if}
    {#if progress}<p role="status">{progress}</p>{/if}
    {#if changeError}<p class="error" role="alert">{changeError}</p>{/if}
  </div>
  {#snippet actions()}
    <Button disabled={busy && !activeJob} autofocus onclick={() => { if (activeJob) void cancelJob(); else changeOpen = false; }}>{t("cancel")}</Button>
    <Button
      variant={change === "delete" ? "destructive" : "primary"}
      disabled={busy} invalid={(change === "mkdir" || change === "rename") && !nameOk}
      onclick={confirm}
    >
      {change === "delete" ? t("files-erase") : change ? t(`files-${change}-confirm`, { count: acting.length }) : ""}
    </Button>
  {/snippet}
</Dialog>

{#if folderRestore}
  <RestoreFolder {api} {...folderRestore} ondone={folderRestored} onclose={() => (folderRestore = null)} />
{/if}

<Dialog bind:open={snapshotsOpen} title={t("files-snapshots-title", { share: shareNamed(versionsOf.share) })}>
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
  .files { display: flex; flex: 1; flex-direction: column; min-height: 0; }
  .hidden, .phone, .phone-line { display: none; }
  .grow { flex: 1; }
  .muted { color: var(--enz-text-muted); }

  .side { display: flex; flex-direction: column; gap: var(--enz-space-6); min-height: 0; padding: var(--enz-space-8) var(--enz-space-6); overflow-y: auto; }
  .side-head { display: flex; flex-direction: column; gap: var(--enz-space-6); }
  .side h1 { padding-inline-start: var(--enz-space-3); }
  .places { display: flex; flex-direction: column; gap: 2px; }
  .place { display: flex; align-items: center; gap: var(--enz-space-5); min-height: 32px; padding: var(--enz-space-4) var(--enz-space-5); border: 0; border-radius: var(--enz-shape-card); background: none; color: var(--enz-text); font: inherit; text-align: start; cursor: pointer; }
  .place span { display: flex; flex: 1; flex-direction: column; min-width: 0; overflow-wrap: anywhere; }
  .place strong { font-weight: var(--enz-weight-medium); }
  .place small { color: var(--enz-text-muted); font-size: var(--enz-text-label); }
  .place.sub { padding-block: var(--enz-space-2); padding-inline-start: 38px; color: var(--enz-text-muted); }
  .place:hover { background: var(--enz-overlay-hover); }
  .place.on { background: var(--enz-sidebar-selected-bg); color: var(--enz-sidebar-selected-ink); }

  .finder { display: grid; grid-template-columns: minmax(0, 1fr); grid-template-rows: minmax(0, 1fr); }
  .finder.detail { grid-template-columns: minmax(0, 1fr) 272px; }
  .middle { container-type: inline-size; position: relative; display: flex; flex-direction: column; align-items: stretch; gap: var(--enz-space-5); min-width: 0; min-height: 0; padding: var(--enz-space-7) var(--enz-space-8) 0; }
  .middle.dragging { outline: 2px dashed var(--enz-accent); outline-offset: -6px; }
  .middle > :global(.button) { align-self: flex-start; }
  .tools { display: flex; flex: none; align-items: center; gap: var(--enz-space-4); min-height: 32px; }
  .tools :global(.button) { flex: none; }
  h2 { margin: 0; font-size: var(--enz-text-body); font-weight: var(--enz-weight-semibold); }
  .deleted :global(.select) { min-width: 0; max-width: 55%; margin-inline-start: auto; }
  .deleted :global(.select select) { min-width: 0; max-width: 100%; text-overflow: ellipsis; }
  .tools > h2:first-child { padding-inline-start: var(--enz-space-3); }
  .crumbs { display: flex; align-items: center; min-width: 0; color: var(--enz-text-muted); }
  .crumbs :global(.icon) { flex: none; }
  .crumbs button { min-width: 0; padding: var(--enz-space-2) var(--enz-space-3); overflow: hidden; border: 0; border-radius: var(--enz-shape-row); background: none; color: var(--enz-text-muted); font: inherit; font-weight: var(--enz-weight-medium); text-overflow: ellipsis; white-space: nowrap; cursor: pointer; }
  .crumbs button.here { color: var(--enz-text); font-weight: var(--enz-weight-semibold); }
  .crumbs button:hover { background: var(--enz-overlay-hover); }

  .strip { display: flex; flex: none; flex-wrap: wrap; align-items: center; gap: var(--enz-space-3) var(--enz-space-4); padding: var(--enz-space-4) var(--enz-space-4) var(--enz-space-4) var(--enz-space-7); border-radius: var(--enz-shape-card); background: var(--enz-surface); box-shadow: inset 0 0 0 1px var(--enz-border); }
  .strip:focus-visible { outline: var(--enz-stroke-focus-ring) solid var(--enz-focus-ring); outline-offset: -2px; }
  .strip span { flex: 1 1 200px; overflow-wrap: anywhere; }
  .strip.warning { background: var(--enz-warning-soft); color: var(--enz-tone-warning-fg); box-shadow: none; }
  .uploads { flex: none; max-height: 30vh; overflow-y: auto; border-radius: var(--enz-shape-card); background: var(--enz-surface); }
  .note { margin: 0; color: var(--enz-text-muted); font-size: var(--enz-text-footnote); }
  .middle > .note { padding-inline-start: var(--enz-space-3); }
  .empty { margin: 0; padding: var(--enz-space-12) var(--enz-space-8); color: var(--enz-text-muted); text-align: center; overflow-wrap: anywhere; }
  .error { margin: 0; color: var(--enz-error); overflow-wrap: anywhere; }
  .wait { margin: 0; color: var(--enz-text-muted); animation: appear 0s 300ms backwards; }
  @keyframes appear { from { visibility: hidden; } }

  .scroll { flex: 1; min-height: 0; margin-inline: calc(-1 * var(--enz-space-3)); padding: 0 var(--enz-space-3) var(--enz-space-8); overflow-y: auto; }
  .head, .entry { display: grid; grid-template-columns: 18px minmax(0, 1fr) 84px 124px 28px; align-items: center; gap: var(--enz-space-6); padding: 0 var(--enz-space-3); }
  .head { position: sticky; z-index: 1; top: 0; height: 34px; border-bottom: var(--enz-stroke-hairline) solid var(--enz-border); background: var(--enz-background); color: var(--enz-text-muted); font-size: var(--enz-text-label); }
  .head button { display: inline-flex; align-items: center; gap: var(--enz-space-1); padding: 0; border: 0; background: none; color: inherit; font: inherit; font-weight: var(--enz-weight-semibold); cursor: pointer; }
  .head button:hover { color: var(--enz-text); }
  .head .up :global(.icon) { rotate: 180deg; }
  .entry { min-height: 42px; border-radius: var(--enz-shape-row); scroll-margin: 40px 0 8px; content-visibility: auto; contain-intrinsic-height: auto 42px; cursor: default; user-select: none; }
  .entry:hover { background: var(--enz-overlay-hover); }
  .entry.on { background: var(--enz-sidebar-selected-bg); }
  .entry.cut .name { opacity: 0.55; }
  .entry:focus-visible { outline-offset: -2px; }
  .check { display: grid; place-items: center; }
  .check input { margin: 0; }
  .size, .modified { color: var(--enz-text-muted); font-size: var(--enz-text-footnote); text-align: end; white-space: nowrap; }
  .head .size, .head .modified { font-size: inherit; }
  .entry .name { display: flex; align-items: center; gap: var(--enz-space-6); min-width: 0; }
  .icon { display: grid; flex: none; color: var(--enz-text-muted); }
  .icon.folder { color: var(--enz-accent); }
  .label { display: flex; flex-direction: column; min-width: 0; padding: 6px 0; }
  .file { display: flex; white-space: pre; }
  .file :first-child { overflow: hidden; text-overflow: ellipsis; }
  .file :nth-child(2) { flex: none; }
  small { overflow: hidden; color: var(--enz-text-muted); font-size: var(--enz-text-label); text-overflow: ellipsis; white-space: nowrap; }
  .more button { display: grid; place-items: center; width: 28px; height: 28px; padding: 0; border: 0; border-radius: 50%; background: none; color: var(--enz-text-muted); cursor: pointer; }
  .more button:hover { background: var(--enz-overlay-hover); color: var(--enz-text); }
  .compact .head, .compact .entry { grid-template-columns: 18px minmax(0, 1fr) 100px; }
  .compact .size, .compact .more, .compact .more-head { display: none; }
  .two-line .entry { contain-intrinsic-height: auto 48px; min-height: 48px; }
  .dated .head, .dated .entry { grid-template-columns: 18px minmax(0, 1fr) 84px 160px 28px; }
  .compact.dated .head, .compact.dated .entry { grid-template-columns: 18px minmax(0, 1fr) 160px; }
  .next { padding: var(--enz-space-6); text-align: center; }
  @container (max-width: 470px) {
    .scroll .head.head { grid-template-columns: 18px minmax(0, 1fr) auto auto 28px; }
    .scroll .entry.entry { grid-template-columns: 18px minmax(0, 1fr) 28px; min-height: 52px; contain-intrinsic-height: auto 52px; }
    .compact .head .size, .compact .more { display: block; }
    .entry .size, .entry .modified { display: none; }
    .phone-line { display: block; }
    .strip { justify-content: flex-end; }
    .strip span { flex-basis: calc(100% - 60px); }
  }

  .info { display: flex; flex-direction: column; gap: var(--enz-space-6); min-height: 0; padding: var(--enz-space-8); overflow-y: auto; border-inline-start: var(--enz-stroke-hairline) solid var(--enz-border); background: var(--enz-surface); }
  .info > :global(*) { flex: none; }
  .bar { position: absolute; z-index: 2; bottom: 16px; left: 50%; display: flex; align-items: center; gap: var(--enz-space-2); max-width: calc(100% - 24px); padding: 6px 8px; translate: -50%; border: var(--enz-stroke-hairline) solid var(--enz-border); border-radius: var(--enz-radius-full); background: var(--enz-surface-elevated); box-shadow: var(--enz-elevation-4); white-space: nowrap; }
  .bar .count { min-width: 0; padding-inline-end: var(--enz-space-6); overflow: hidden; font-weight: var(--enz-weight-semibold); text-overflow: ellipsis; }
  .bar :global(.icon-button) { flex: none; color: var(--enz-text); }
  .bar .danger :global(.icon-button) { color: var(--enz-destructive); }
  .touch-bar { padding-bottom: 80px; }
  .undo { position: fixed; bottom: 24px; left: 50%; z-index: 5; display: flex; align-items: center; gap: 10px; box-sizing: border-box; width: min(32rem, calc(100vw - 32px)); padding: 10px 16px; transform: translateX(-50%); border: 1px solid var(--enz-border); border-radius: var(--enz-shape-card); background: var(--enz-surface-elevated); box-shadow: var(--enz-elevation-4); }
  .undo span { flex: 1; min-width: 0; }
  .undo :global(button) { flex: none; }
  /* Messages, the Undo strip and the selection bar stack instead of covering each other. */
  :global(body):has(.bar) .undo, :global(body):has(.bar) :global(.toasts), :global(body):has(.undo) :global(.toasts) { bottom: 92px; }
  :global(body):has(.bar):has(.undo) :global(.toasts) { bottom: 160px; }

  .sheet { width: min(420px, 100vw); max-width: none; height: fit-content; max-height: 85dvh; margin: auto auto 0; padding: 0; overflow: hidden auto; border: 0; border-radius: var(--enz-shape-dialog) var(--enz-shape-dialog) 0 0; background: var(--enz-surface-elevated); color: var(--enz-text); box-shadow: var(--enz-elevation-4); }
  .sheet::backdrop { background: var(--enz-overlay); }
  .sheet .info { position: relative; padding: var(--enz-space-10) var(--enz-space-10) max(var(--enz-space-8), env(safe-area-inset-bottom)); overflow: visible; border: 0; background: none; }
  .close { position: absolute; top: 32px; right: 32px; z-index: 1; }
  @media (prefers-reduced-motion: no-preference) {
    .sheet[open] { animation: rise var(--enz-motion-normal) ease; }
    @keyframes rise { from { translate: 0 40px; opacity: 0; } }
  }

  .form { display: flex; flex-direction: column; gap: var(--enz-space-5); color: var(--enz-text); }
  .form p { margin: 0; color: var(--enz-text-muted); }
  .form p.error { color: var(--enz-error); }
  .form ul { margin: 0; padding-inline-start: var(--enz-space-8); overflow-wrap: anywhere; }
  .folders { display: flex; flex-direction: column; max-height: 40vh; overflow: auto; margin: 0 calc(var(--enz-space-5) * -1); }

  @media (max-width: 820px) {
    .phone-head { display: flex; align-items: center; gap: var(--enz-space-8); padding: var(--enz-space-5) var(--enz-space-6); border-bottom: var(--enz-stroke-hairline) solid var(--enz-border); background: var(--enz-surface); }
    .phone-head h1 { margin: 0; font-size: var(--enz-text-title); font-weight: var(--enz-weight-extrabold); }
    .side-head, .crumbs, .desk { display: none; }
    .phone { display: inline-flex; }
    h2.phone { display: block; min-width: 0; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
    h2 { font-size: var(--enz-text-section); }
    .side { padding: var(--enz-space-5) var(--enz-space-6); }
    .place { min-height: 52px; }
    .place.sub { min-height: 44px; }
    .middle { padding: var(--enz-space-5) var(--enz-space-6) 0; }
    .tools { min-height: 40px; }
    .tools :global(.icon-button) { width: 40px; height: 40px; }
    .head { display: none; }
    .scroll .entry.entry { grid-template-columns: 34px minmax(0, 1fr) 40px; gap: var(--enz-space-3); min-height: 58px; padding: 0; contain-intrinsic-height: auto 58px; }
    .check { width: 34px; min-height: 44px; }
    .check input { width: 17px; height: 17px; }
    .entry .size, .entry .modified { display: none; }
    .phone-line { display: block; }
    .file { display: inline; overflow-wrap: anywhere; white-space: pre-wrap; }
    .more button { width: 40px; height: 44px; }
    .sheet { width: 100vw; }
    .bar { right: 12px; left: 12px; justify-content: space-between; translate: none; }
    .bar .count { margin-inline-end: auto; }
    .bar :global(.icon-button) { width: 40px; height: 40px; }
  }
</style>
