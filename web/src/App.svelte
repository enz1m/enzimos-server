<script lang="ts">
  import { onAssistantChange } from "./lib/assistant/changes";
  import { clearTransientToasts } from "./lib/ui/toast.svelte";
  import LoadError from "./lib/LoadError.svelte";
  import { pages, parseLocation, preload, routePath } from "./pages/routes";
  import { onMount, untrack } from "svelte";
  import { ApiFailure, api, setCsrfToken } from "./lib/api/client";
  import type { Session } from "./lib/api/generated/Session";
  import type { SystemStats } from "./lib/api/generated/SystemStats";
  import NotificationBell from "./lib/notifications/NotificationBell.svelte";
  import Assistant from "./lib/assistant/Assistant.svelte";
  import AccountMenu from "./lib/account/AccountMenu.svelte";
  import StatusIndicators from "./lib/StatusIndicators.svelte";
  import type { PoolGlance } from "./lib/api/generated/PoolGlance";
  import { setLocale, t } from "./lib/i18n";
  import { pollVisible } from "./lib/poll";
  import { shouldLoadAgain, watchInput } from "./lib/updated";
  import { leaving, type Leaving } from "./lib/leaving.svelte";
  import { AppShell, AuthCard, Button, IconButton, Question, Sidebar, Toasts, showToast, type SidebarGroup } from "./lib/ui";
  import Workspace from "./pages/Workspace.svelte";
  import { navigation } from "./lib/storage/navigation";
  import type { PendingPairing } from "./lib/api/generated/PendingPairing";
  import { dashboardUrls } from "./lib/account/setup";
  import PairingCode from "./lib/devices/PairingCode.svelte";

  type View = { kind: "loading" } | { kind: "starting" } | { kind: "unreachable" } | { kind: "setup" } | { kind: "login" } | { kind: "app" };
  let view = $state<View>({ kind: "loading" });
  let session = $state<Session | null>(null);
  let server = $state("");
  const initialRoute =
    typeof location === "undefined"
      ? { page: "overview", poolTab: "pools" }
      : parseLocation(location.pathname, location.hash);
  // An agent sent the browser here to ask for access.
  const connecting = location.pathname === "/connect-agent";
  let page = $state(initialRoute.page);
  let fileTarget = $state.raw<{share:string;snapshot?:import("./lib/api/client").FileSnapshot;view?:string}>();
  $effect(()=>{const _p = page; untrack(clearTransientToasts); if(_p!=="files") fileTarget=undefined;});
  let poolTab = $state(initialRoute.poolTab);
  $effect(() => {
    if (view.kind !== "app" || page !== "pools" || typeof history === "undefined" || typeof location === "undefined") return;
    const target = routePath("pools", poolTab);
    if (location.pathname !== target) {
      history.pushState({ page: "pools", poolTab }, "", target);
    }
  });
  let appsReset = $state(0);
  // Links between pages; "disks" is the pools page's disks, "backups" opens the unified backups page.
  // "disk:ID" is that disk, "pool:NAME" that pool, "app:ID" that app,
  // "settings:TAB" that part of the settings, "files:VIEW:SHARE" that folder or a view of it.
  let shownDisk = $state("");
  let shownPool = $state.raw<{ name: string }>();
  let shownShare = $state.raw<{ name: string }>();
  let shownApp = $state.raw<{ id: string }>();
  let shownTab = $state.raw<{ tab: string }>();
  let question = $state<Leaving | null>(null);
  let leave = () => {};
  function asked(then: () => void): boolean {
    question = leaving();
    leave = then;
    return !!question;
  }
  function go(next: string, push = true, sure = false) {
    if (!sure && next !== page && asked(() => go(next, push, true))) return;
    shownDisk = next.startsWith("disk:") ? next.slice(5) : "";
    shownPool = next.startsWith("pool:") ? { name: next.slice(5) } : undefined;
    shownShare = next.startsWith("shares:") ? { name: next.slice(7) } : undefined;
    shownApp = next.startsWith("app:") ? { id: next.slice(4) } : undefined;
    shownTab = next.startsWith("settings:") ? { tab: next.slice(9) } : undefined;
    const files = next.match(/^files:(\w*):(.+)$/s);
    if (files) fileTarget = { share: files[2], view: files[1] };
    if (shownDisk) next = "disks";
    if (shownPool) next = "pools";
    if (shownShare) next = "shares";
    if (shownApp) next = "apps";
    if (shownTab) next = "settings";
    if (files) next = "files";
    const nextPoolTab = next === "disks" ? "disks" : "pools";
    const nextPage = next === "disks" ? "pools" : next === "backups" ? "snapshots" : next;
    poolTab = nextPoolTab;
    page = nextPage;
    if (push && typeof history !== "undefined" && typeof location !== "undefined" && nextPage !== "not-found") {
      const target = routePath(nextPage, nextPoolTab);
      if (location.pathname !== target || location.hash) {
        history.pushState({ page: nextPage, poolTab: nextPoolTab }, "", target);
      }
    }
  }
  let stats = $state<SystemStats | null>(null);
  let poolGlances = $state.raw<PoolGlance[]>([]);
  let cpuHistory = $state<number[]>([]);
  let networkHistory = $state<number[]>([]);
  let notifRefresh = $state(0);
  // The chat that was open when the page loaded itself again.
  const CHAT = "enzimos-open-chat";
  let openChat: string | null = null;
  try {
    openChat = sessionStorage.getItem(CHAT);
    sessionStorage.removeItem(CHAT);
  } catch {}
  let assistantOpen = $state(openChat !== null);
  let assistantChat = $state(openChat ?? "");
  let assistantText = $state("");
  let assistantOf = "";
  /** On a phone the chat made room for a page it opened. */
  let assistantAside = $state(false);
  $effect(() => { if (assistantOpen) assistantAside = false; });
  let events: EventSource | null = null;
  let pairings = $state<PendingPairing[]>([]);
  let hidden = $state<string[]>([]);
  let devicesVersion = $state(0);
  const visiblePairings = $derived(pairings.filter((p) => !hidden.includes(p.id)));

  // The server's own screen shows codes without anyone signed in: the
  // console reads them from a file only it can read and hands them over here.
  (window as unknown as { enzimosConsolePairing?: (p: PendingPairing | null) => void }).enzimosConsolePairing = (p) => {
    pairings = p ? [p] : [];
  };

  let consoleAddresses = $state<string[]>([]);
  (window as unknown as { enzimosConsoleAddresses?: (a: string[]) => void }).enzimosConsoleAddresses = (a) => {
    consoleAddresses = a;
  };

  // The local console passes the setup code in the fragment, which never
  // leaves the machine; it is removed from the address bar at once.
  const setupFromConsole = new URLSearchParams(location.hash.slice(1)).get("setup") ?? "";
  if (setupFromConsole) history.replaceState(null, "", location.pathname);

  let driveFailed = $state(false);
  function checkDrive(error: unknown) {
    if (error instanceof ApiFailure && error.code === "system-drive-failed") {
      driveFailed = true;
      events?.close();
    }
  }

  onMount(() => {
    let checking = false;
    const driveCheck = window.setInterval(async () => {
      const consolePage = (view.kind === "login" || view.kind === "setup") && ["127.0.0.1", "localhost"].includes(location.hostname);
      if (checking || (!driveFailed && view.kind !== "app" && !consolePage)) return;
      checking = true;
      try {
        const health = await api.health();
        if (consolePage) server = health.hostname;
        if (driveFailed && health.status === "ok" && !health.starting) {
          driveFailed = false;
          await start();
        }
      } catch (error) { checkDrive(error); }
      finally { checking = false; }
    }, 15000);
    start();
    const stopWatching = watchInput();
    const stopAsking = pollVisible(async () => {
      if (view.kind !== "app" || connecting || leaving() || !(await shouldLoadAgain())) return;
      if (assistantOpen) sessionStorage.setItem(CHAT, assistantChat);
      location.reload();
    }, 30_000);
    const syncFromUrl = () => {
      const next = parseLocation(location.pathname, location.hash);
      if (next.page !== page && leaving()) {
        history.pushState({ page, poolTab }, "", routePath(page, poolTab));
        asked(() => go(next.poolTab === "disks" ? "disks" : next.page, true, true));
        return;
      }
      page = next.page;
      poolTab = next.poolTab;
    };
    window.addEventListener("popstate", syncFromUrl);
    window.addEventListener("hashchange", syncFromUrl);
    return () => {
      window.clearInterval(driveCheck);
      stopWatching();
      stopAsking();
      events?.close();
      window.removeEventListener("popstate", syncFromUrl);
      window.removeEventListener("hashchange", syncFromUrl);
    };
  });

  async function start() {
    if (view.kind !== "starting") view = { kind: "loading" };
    try {
      preload(page);
      const health = await api.health();
      server = health.hostname;
      if (health.setupRequired) {
        view = { kind: "setup" };
        return;
      }
      if (health.starting) {
        view = { kind: "starting" };
        setTimeout(start, 2000);
        return;
      }
    } catch (error) {
      checkDrive(error);
      view = { kind: "unreachable" };
      return;
    }
    try {
      signedIn(await api.session());
    } catch {
      view = { kind: "login" };
    }
  }

  function signedIn(s: Session) {
    // After a session ran out, the next person may be another one.
    if (assistantOf && assistantOf !== s.account.uid128) assistantChat = assistantText = "";
    assistantOf = s.account.uid128;
    session = s;
    setCsrfToken(s.csrfToken);
    if (s.locale) {
      try {
        localStorage.setItem("enzimos-locale", s.locale);
      } catch {
      }
      void setLocale(s.locale);
    }
    view = { kind: "app" };
    poolGlances = [];
    notifRefresh++;
    events?.close();
    events = new EventSource("/api/v1/events");
    const source = events;
    let connected = false;
    source.onopen = () => {
      if (connected) notifRefresh++;
      connected = true;
    };
    let checkingSession = false;
    source.onerror = () => {
      if (checkingSession || events !== source) return;
      checkingSession = true;
      api
        .session()
        .then((next) => {
          if (events !== source) return;
          if (session && next.account.role !== session.account.role) {
            signedIn(next);
          } else {
            session = next;
          }
        })
        .catch((err) => {
          if (events !== source) return;
          if (err instanceof ApiFailure && err.status === 401) {
            source.close();
            events = null;
            session = null;
            setCsrfToken("");
            view = { kind: "login" };
          }
        })
        .finally(() => {
          checkingSession = false;
        });
    };
    events.addEventListener("stats", (e) => {
      stats = JSON.parse((e as MessageEvent).data);
      server = stats?.hostname ?? server;
      cpuHistory = [...cpuHistory.slice(-59), stats?.cpuPercent ?? 0];
      const received = (stats?.network ?? []).reduce((sum, i) => sum + i.receiveBytesPerSecond, 0);
      networkHistory = [...networkHistory.slice(-59), received];
    });
    events.addEventListener("pools", (e) => (poolGlances = JSON.parse((e as MessageEvent).data)));
    api.devices().then((d) => (pairings = d.pending)).catch(() => {});
    events.addEventListener("pairing", (e) => {
      const p: PendingPairing = JSON.parse((e as MessageEvent).data);
      pairings = [p, ...pairings.filter((q) => q.id !== p.id)];
    });
    events.addEventListener("pairing-done", (e) => {
      const id = (e as MessageEvent).data;
      pairings = pairings.filter((p) => p.id !== id);
    });
    events.addEventListener("devices", () => devicesVersion++);
    events.addEventListener("notification", (e) => {
      const n = JSON.parse((e as MessageEvent).data) as { level?: string; severity?: string; title?: string; body?: string };
      notifRefresh++;
      const tone = n.severity === "critical" || n.level === "error"
        ? "error"
        : n.severity === "warning" || n.level === "warning"
          ? "warning"
          : n.level === "success"
            ? "success"
            : "info";
      if (n.title) showToast(tone, n.title, n.body ?? "");
    });
  }

  async function signOut() {
    events?.close();
    try {
      await api.logout();
    } finally {
      session = null;
      setCsrfToken("");
      assistantOpen = assistantAside = false;
      assistantChat = assistantText = "";
      page = "overview";
      poolTab = "pools";
      if (typeof history !== "undefined" && typeof location !== "undefined" && location.pathname !== "/") {
        history.replaceState(null, "", "/");
      }
      view = { kind: "login" };
    }
  }

  const admin = $derived(session?.account.role === "admin");
  const groups = $derived<SidebarGroup[]>(navigation(admin));
  const refreshSession = () => api.session().then((s) => (session = s)).catch(() => {});
  onAssistantChange(() => notifRefresh++);
</script>

{#snippet assistant()}
  <Assistant bind:chatId={assistantChat} bind:text={assistantText} onclose={() => (assistantOpen = false)} onnavigate={(next) => {
    if (window.innerWidth <= 1360) assistantOpen = false;
    go(next);
  }} onlink={(next) => {
    if (matchMedia("(max-width: 720px)").matches) {
      assistantOpen = false;
      assistantAside = true;
    }
    go(next);
  }} />
{/snippet}
{#snippet back()}
  <Button icon="sparkles" onclick={() => (assistantOpen = true)}>{t("assistant-back")}</Button>
  <IconButton icon="x" label={t("close")} onclick={() => (assistantAside = false)} />
{/snippet}

{#if driveFailed}
  <AuthCard title={t("drive-failed")}>
    <p role="alert">{t("drive-failed-help")}</p>
  </AuthCard>
{:else if view.kind === "setup"}
  {#await pages.setup()}
    <p class="center" role="status">{t("loading")}</p>
  {:then { default: Setup }}
    <Setup code={setupFromConsole} urls={dashboardUrls(server, consoleAddresses)} onsignedin={signedIn} onrestored={() => (view = { kind: "login" })} />
  {:catch}
    <LoadError />
  {/await}
{:else if view.kind === "login"}
  {#await pages.login()}
    <p class="center" role="status">{t("loading")}</p>
  {:then { default: Login }}
    <Login server={server || location.hostname} addresses={consoleAddresses} onsignedin={signedIn} />
  {:catch}
    <LoadError />
  {/await}
{:else if view.kind === "unreachable"}
  <AuthCard title={t("error-unreachable")} intro={t("startup-retry-hint")}>
    <Button variant="primary" onclick={start}>{t("startup-retry")}</Button>
  </AuthCard>
{:else if view.kind === "loading" || view.kind === "starting"}
  <p class="center" role="status">{t(view.kind === "loading" ? "loading" : "step-starting")}</p>
{:else if view.kind === "app" && session && connecting}
  {#await pages["connect-agent"]()}
    <p class="center" role="status">{t("loading")}</p>
  {:then { default: ConnectAgent }}
    <ConnectAgent {server} account={session.account.name} query={location.search} />
  {:catch}
    <LoadError />
  {/await}
{:else if view.kind === "app" && session}
  <AppShell route={page} panel={admin && assistantOpen ? assistant : undefined} foot={admin && assistantAside ? back : undefined} flush={page === "shares" || page === "files" || (page === "users" && admin) || page === "pools" || page === "apps" || page === "vms" || page.startsWith("vm:") || page === "network" || page === "settings"} wide={page === "overview" || page === "notifications" || page === "activity" || page === "developer" || page.startsWith("sandbox:")}>
    {#snippet sidebar()}<Sidebar {preload} {groups} selected={page.startsWith("sandbox:") ? "developer" : page} onselect={(id) => { if (id === "apps") appsReset += 1; go(id); }} />{/snippet}
    {#snippet status()}<StatusIndicators {stats} pools={poolGlances} onnavigate={go} />{/snippet}
    {#snippet trailing()}
      {#if admin}<IconButton icon="sparkles" label={t("assistant")} onclick={() => (assistantOpen = !assistantOpen)} />{/if}
      <NotificationBell onnavigate={go} refreshSignal={notifRefresh} onchanged={() => notifRefresh++} />
      <AccountMenu name={session?.account.name ?? ""} onsignout={signOut} />
    {/snippet}
    {#if page === "not-found"}
      <section class="not-found">
        <h1>{t("not-found-title")}</h1>
        <p>{t("not-found-description")}</p>
        <Button variant="primary" onclick={() => go("overview")}>{t("not-found-action")}</Button>
      </section>
    {:else if page === "overview"}
      {#await pages.overview()}
        <p role="status">{t("loading")}</p>
      {:then { default: Overview }}
        <Overview {stats} {cpuHistory} {networkHistory} {admin} onnavigate={go} />
      {:catch}
        <LoadError />
      {/await}
    {:else if page === "notifications" || page === "activity"}
      {#await pages.notifications()}
        <p role="status">{t("loading")}</p>
      {:then { default: Notifications }}
        <Notifications {admin} activity={page === "activity"} refreshSignal={notifRefresh} onnavigate={go} onchanged={() => notifRefresh++} />
      {:catch}
        <LoadError />
      {/await}
    {:else if page === "devices"}
      {#await pages.devices()}
        <p role="status">{t("loading")}</p>
      {:then { default: Devices }}
        <Devices openShares={() => go('shares')} admin={session.account.role === "admin"} {server} version={devicesVersion} />
      {:catch}
        <LoadError />
      {/await}
    {:else if page === "local-ai" && admin}
      {#await pages["local-ai"]()}
        <p role="status">{t("loading")}</p>
      {:then { default: LocalAi }}
        <LocalAi {server} />
      {:catch}
        <LoadError />
      {/await}
    {:else if page === "automation" && admin}
      {#await pages.automation()}
        <p role="status">{t("loading")}</p>
      {:then { default: Automation }}
        <Automation />
      {:catch}
        <LoadError />
      {/await}
    {:else if page === "network" && admin}
      {#await pages.network()}
        <p role="status">{t("loading")}</p>
      {:then { default: Network }}
        <Network {server} {stats} onnavigate={go} />
      {:catch}
        <LoadError />
      {/await}
    {:else if page === "servers" && admin}
      {#await pages.servers()}
        <p role="status">{t("loading")}</p>
      {:then { default: Servers }}
        <Servers {server} version={devicesVersion} />
      {:catch}
        <LoadError />
      {/await}
    {:else if page === "files"}
      {#await pages.files()}
        <p role="status">{t("loading")}</p>
      {:then { default: Files }}
        <Files account={session.account.name} initialShare={fileTarget?.share} initialSnapshot={fileTarget?.snapshot} target={fileTarget?.view === undefined ? undefined : fileTarget} />
      {:catch}
        <LoadError />
      {/await}
    {:else if page === "users" && !admin}
      {#await pages.users()}
        <p role="status">{t("loading")}</p>
      {:then { default: Users }}
        <Users account={session.account} admin={false} onchanged={refreshSession} />
      {:catch}
        <LoadError />
      {/await}
      {#await import("./lib/settings/Access.svelte")}
        <p role="status">{t("loading")}</p>
      {:then { default: Access }}
        <Access admin={false} />
      {:catch}
        <LoadError />
      {/await}
    {:else if admin}
      <Workspace appsReset={appsReset} browse={(share,snapshot)=>{fileTarget={share,snapshot};go("files")}} {page} account={session.account} {server} {stats} onnavigate={go} onaccount={refreshSession} bind:poolTab diskPreview={shownDisk} openPool={shownPool} openShare={shownShare} openApp={shownApp} openTab={shownTab} />
    {:else}
      <section class="not-found">
        <h1>{t("not-found-title")}</h1>
        <p>{t("not-found-description")}</p>
        <Button variant="primary" onclick={() => go("overview")}>{t("not-found-action")}</Button>
      </section>
    {/if}
  </AppShell>
{/if}
<PairingCode pending={visiblePairings} cancellable={view.kind === "app"} ondismiss={(id) => (hidden = [...hidden, id])} />
<Toasts />
<Question
  bind:open={() => !!question, (v) => { if (!v) question = null; }}
  icon="triangle-alert"
  title={question?.title ?? ""}
  text={question?.text ?? ""}
  confirm={question?.confirm ?? ""}
  destructive
  onconfirm={() => { question = null; leave(); }}
/>

<style>
  .center { display: grid; place-items: center; min-height: 100vh; margin: 0; color: var(--enz-text-muted); }
  .not-found { max-width: 480px; margin: 48px auto; display: flex; flex-direction: column; align-items: flex-start; gap: 12px; }
  .not-found h1 { margin: 0; font-size: var(--enz-text-title); }
  .not-found p { margin: 0; color: var(--enz-text-muted); }
</style>
