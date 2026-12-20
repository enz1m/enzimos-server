<script lang="ts">
  import { onMount } from "svelte";
  import { api, setCsrfToken } from "./lib/api/client";
  import type { Session } from "./lib/api/generated/Session";
  import type { SystemStats } from "./lib/api/generated/SystemStats";
  import NotificationBell from "./lib/notifications/NotificationBell.svelte";
  import { setLocale, t } from "./lib/i18n";
  import { AppShell, AuthCard, Button, IconButton, Sidebar, Toasts, showToast, type SidebarGroup } from "./lib/ui";
  import Access from "./lib/settings/Access.svelte";
  import Login from "./pages/Login.svelte";
  import Notifications from "./pages/Notifications.svelte";
  import Overview from "./pages/Overview.svelte";
  import Setup from "./pages/Setup.svelte";
  import Workspace from "./pages/Workspace.svelte";
  import Users from "./pages/Users.svelte";
  import Files from "./pages/Files.svelte";
  import { navigation } from "./lib/storage/navigation";
  import type { PendingPairing } from "./lib/api/generated/PendingPairing";
  import PairingCode from "./lib/devices/PairingCode.svelte";
  import Devices from "./pages/Devices.svelte";
  import Servers from "./pages/Servers.svelte";
  import Network from "./pages/Network.svelte";
  import Automation from "./pages/Automation.svelte";

  type View = { kind: "loading" } | { kind: "unreachable" } | { kind: "setup" } | { kind: "login" } | { kind: "app" };
  let view = $state<View>({ kind: "loading" });
  let session = $state<Session | null>(null);
  let server = $state("");
  let page = $state(
    typeof location !== "undefined" && location.hash.startsWith("#settings") ? "settings" : "overview",
  );
  let fileTarget = $state<{share:string;snapshot:import("./lib/api/client").FileSnapshot}>();
  $effect(()=>{if(page!=="files") fileTarget=undefined});
  let poolTab = $state("pools");
  // Links between pages; "disks" is the pools page's disks, "backups" opens the unified backups page.
  function go(next: string) {
    poolTab = next === "disks" ? "disks" : "pools";
    page = next === "disks" ? "pools" : next === "backups" ? "snapshots" : next;
  }
  let stats = $state<SystemStats | null>(null);
  let cpuHistory = $state<number[]>([]);
  let networkHistory = $state<number[]>([]);
  let notifRefresh = $state(0);
  let events: EventSource | null = null;
  // Codes computers are waiting for, newest first.
  let pairings = $state<PendingPairing[]>([]);
  let hidden = $state<string[]>([]);
  let devicesVersion = $state(0);
  const visiblePairings = $derived(pairings.filter((p) => !hidden.includes(p.id)));

  // The server's own screen shows codes without anyone signed in: the
  // console reads them from a file only it can read and hands them over here.
  (window as unknown as { enzimosConsolePairing?: (p: PendingPairing | null) => void }).enzimosConsolePairing = (p) => {
    pairings = p ? [p] : [];
  };

  // The local console passes the setup code in the fragment, which never
  // leaves the machine; it is removed from the address bar at once.
  const setupFromConsole = new URLSearchParams(location.hash.slice(1)).get("setup") ?? "";
  if (setupFromConsole) history.replaceState(null, "", location.pathname);

  onMount(() => {
    start();
    const onHash = () => {
      if (location.hash.startsWith("#settings")) page = "settings";
    };
    window.addEventListener("hashchange", onHash);
    return () => {
      events?.close();
      window.removeEventListener("hashchange", onHash);
    };
  });

  async function start() {
    view = { kind: "loading" };
    try {
      const health = await api.health();
      server = health.hostname;
      if (health.setupRequired) {
        view = { kind: "setup" };
        return;
      }
    } catch {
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
    session = s;
    setCsrfToken(s.csrfToken);
    if (s.locale) {
      try {
        localStorage.setItem("enzimos-locale", s.locale);
      } catch {
        // Ignore storage errors.
      }
      void setLocale(s.locale);
    }
    view = { kind: "app" };
    notifRefresh++;
    events?.close();
    events = new EventSource("/api/v1/events");
    events.addEventListener("stats", (e) => {
      stats = JSON.parse((e as MessageEvent).data);
      server = stats?.hostname ?? server;
      cpuHistory = [...cpuHistory.slice(-59), stats?.cpuPercent ?? 0];
      const received = (stats?.network ?? []).reduce((sum, i) => sum + i.receiveBytesPerSecond, 0);
      networkHistory = [...networkHistory.slice(-59), received];
    });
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
      view = { kind: "login" };
    }
  }

  const admin = $derived(session?.account.role === "admin");
  const groups = $derived<SidebarGroup[]>(navigation(admin));
  const refreshSession = () => api.session().then((s) => (session = s)).catch(() => {});
</script>

{#if view.kind === "setup"}
  <Setup code={setupFromConsole} onsignedin={signedIn} onrestored={() => (view = { kind: "login" })} />
{:else if view.kind === "login"}
  <Login server={server || location.hostname} onsignedin={signedIn} />
{:else if view.kind === "unreachable"}
  <AuthCard title={t("error-unreachable")} intro={t("startup-retry-hint")}>
    <Button variant="primary" onclick={start}>{t("startup-retry")}</Button>
  </AuthCard>
{:else if view.kind === "loading"}
  <p class="center" role="status">{t("loading")}</p>
{:else if view.kind === "app" && session}
  <AppShell route={page} flush={page === "shares" || (page === "users" && admin) || page === "pools" || page === "apps" || page === "vms" || page.startsWith("vm:") || page === "network" || page === "settings"} wide={page === "overview" || page === "notifications"}>
    {#snippet sidebar()}<Sidebar title={server || t("app-name")} {groups} bind:selected={page} />{/snippet}
    {#snippet trailing()}
      <NotificationBell onnavigate={go} refreshSignal={notifRefresh} onchanged={() => notifRefresh++} />
      <span class="account">{session?.account.name}</span>
      <IconButton icon="log-out" label={t("sign-out")} onclick={signOut} />
    {/snippet}
    {#if page === "overview"}
      <Overview {stats} {cpuHistory} {networkHistory} {admin} onnavigate={go} />
    {:else if page === "notifications"}
      <Notifications refreshSignal={notifRefresh} onnavigate={go} onchanged={() => notifRefresh++} />
    {:else if page === "devices"}
      <Devices admin={session.account.role === "admin"} {server} version={devicesVersion} />
    {:else if page === "automation" && admin}
      <Automation />
    {:else if page === "network" && admin}
      <Network {server} {stats} onnavigate={go} />
    {:else if page === "servers" && admin}
      <Servers {server} version={devicesVersion} />
    {:else if page === "files"}
      <Files initialShare={fileTarget?.share} initialSnapshot={fileTarget?.snapshot} />
    {:else if page === "users" && !admin}
      <Users account={session.account} admin={false} onchanged={refreshSession} />
      <Access admin={false} />
    {:else if admin}
      <Workspace browse={(share,snapshot)=>{fileTarget={share,snapshot};go("files")}} {page} account={session.account} {server} {stats} onnavigate={go} onaccount={refreshSession} bind:poolTab />
    {/if}
  </AppShell>
{/if}
<PairingCode pending={visiblePairings} cancellable={view.kind === "app"} ondismiss={(id) => (hidden = [...hidden, id])} />
<Toasts />

<style>
  .center { display: grid; place-items: center; min-height: 100vh; margin: 0; color: var(--enz-text-muted); }
  .account { color: var(--enz-text-muted); padding-inline: var(--enz-space-3); }
</style>
