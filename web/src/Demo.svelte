<script lang="ts">
  import {fixtureStorage} from "./demo-smart";
  import { untrack } from "svelte";
  import type { BootSecurity } from "./lib/api/generated/BootSecurity";
  import type { Disk } from "./lib/api/generated/Disk";
  import type { Notification } from "./lib/api/generated/Notification";
  import type { SystemStats } from "./lib/api/generated/SystemStats";
  import { t } from "./lib/i18n";
  import { AppShell, IconButton, Sidebar } from "./lib/ui";
  import Login from "./pages/Login.svelte";
  import Overview from "./pages/Overview.svelte";
  import Setup from "./pages/Setup.svelte";
  import Workspace from "./pages/Workspace.svelte";
  import Users from "./pages/Users.svelte";
  import Files from "./pages/Files.svelte";
  import { demoFiles } from "./demo-files";
  import { agents as demoAgents } from "./demo-alerts";
  import { screenshotUrl } from "./lib/api/client";
  import { navigation } from "./lib/storage/navigation";
  import PlanReview from "./lib/storage/PlanReview.svelte";
  import { Button, Dialog } from "./lib/ui";
  import { storage as plainStorage, accounts, snapshots, poolPlan, importPlan, adoptPlan, parityPlan, adopted, incompleteImport, troubled, lockedEncrypted, replacePlan, arrayReplacePlan, realImports, cachePlan, destroyPlan, erasePlan } from "./demo-storage";
  import { apps as demoApps, immichDetails, installPlan } from "./demo-apps";
  import { devices as demoDevices, linkPairing as demoLinkPairing, pairing as demoPairing } from "./demo-devices";
  import { rollbackPlan, unsupported, upToDate, updatePlan, updates as demoUpdates } from "./demo-updates";
  import { nearby as demoNearby, peers as demoPeers } from "./demo-servers";
  import Servers from "./pages/Servers.svelte";
  import Devices from "./pages/Devices.svelte";
  import Settings from "./pages/Settings.svelte";
  import Network from "./pages/Network.svelte";
  import { network as demoNetwork, networkPending, vpn as demoVpn, vpnAdded, vpnOff } from "./demo-network";
  import { restoreReport, restoreSummary } from "./demo-power";
  import PairingCode from "./lib/devices/PairingCode.svelte";
  import { demoSource } from "./demo-vms";
  import { useSource } from "./lib/vms/source";
  import Vms from "./pages/vms/Vms.svelte";
  import SystemDevices from "./pages/vms/SystemDevices.svelte";

  let { screen }: { screen: string } = $props();
  const now = Math.floor(Date.now() / 1000);
  const stats: SystemStats = {
    hostname: "tower",
    uptimeSeconds: 4 * 86400 + 7 * 3600,
    load: [0.42, 0.37, 0.31],
    cpuCount: 8,
    cpuPercent: 7,
    memoryTotalBytes: 34_359_738_368,
    memoryAvailableBytes: 22_548_578_304,
    network: [{ name: "enp3s0", receiveBytesPerSecond: 41_200_000, transmitBytesPerSecond: 6_800_000 }],
  };
  const networkHistory = [12, 18, 30, 41, 38, 22, 15, 9, 14, 26, 44, 41, 39, 36, 41, 33, 20, 12, 9, 7, 16, 28, 35, 40, 41].map((m) => m * 1_000_000);
  const cpuHistory = [5, 6, 4, 9, 12, 8, 7, 6, 18, 24, 15, 9, 7, 6, 5, 8, 11, 7, 6, 7, 5, 4, 6, 9, 7];
  const disks: Disk[] = [
    { name: "nvme0n1", id: "1", model: "Samsung SSD 980 PRO 1TB", serial: "S5", sizeBytes: 1_000_204_886_016, rotational: false, transport: "nvme", health: "good", healthNotes: [], temperatureCelsius: 41, asleep: false },
    { name: "sda", id: "2", model: "WDC WD80EFZZ", serial: "WD", sizeBytes: 8_001_563_222_016, rotational: true, transport: "sata", health: "good", healthNotes: [], temperatureCelsius: 33, asleep: false },
    { name: "sdb", id: "3", model: "ST8000VN004", serial: "ZA", sizeBytes: 8_001_563_222_016, rotational: true, transport: "sata", health: "good", healthNotes: [], temperatureCelsius: 35, asleep: false },
    { name: "sdc", id: "4", model: "WDC WD40EFRX", serial: "WC", sizeBytes: 4_000_787_030_016, rotational: true, transport: "sata", health: "attention", healthNotes: ["12 bad sectors replaced"], temperatureCelsius: 38, asleep: false },
    { name: "sdd", id: "5", model: "USB disk", serial: "", sizeBytes: 64_023_257_088, rotational: false, transport: "usb", health: "unknown", healthNotes: ["no SMART data"], asleep: false },
  ];
  const notifications: Notification[] = [
    { id: 3, at: now - 600, level: "warning", title: "Disk WDC WD40EFRX (sdc) needs attention", body: "12 bad sectors replaced. Your data is still readable: back up and plan a replacement.", read: false },
    { id: 2, at: now - 7200, level: "success", title: "Update 0.1.0 installed", body: "", read: true },
    { id: 1, at: now - 90000, level: "info", title: "Administrator anna created", body: "", read: true },
  ];
  const bootOn: BootSecurity = { secureBoot: true, lockdown: "integrity", encryption: "luks2", tpm: true, tpmUnlock: "sealed", recoveryKey: true, ownerCertificateSha1: "89:67:01:80:56:0C:EC:DD:C0:16:A3:E4:D4:B1:B9:F9:54:8C:30:9A" };
  const bootOff: BootSecurity = { ...bootOn, secureBoot: false, lockdown: "none" };
  // The screen is chosen once, from the address.
  const initial = untrack(() => screen);
  let page = $state(["pools", "shares", "import", "snapshots", "users", "settings", "apps", "devices", "servers", "vms", "files"].includes(initial) ? initial : "overview");
  // "account" and "share-…" show a member's view of their own account; "disks" the pools page's disks.
  const member = initial === "account" || initial.startsWith("share-");
  const diskScreens = ["disks", "disk-details", "disk-burn-in", "disk-erase", "erase-review"];
  let poolTab = $state(diskScreens.includes(initial) ? "disks" : "pools");
  if (diskScreens.includes(initial)) page = "pools";
  const diskPreview = initial === "disk-details" ? "wwn-5QG4ABCD" : initial === "disk-burn-in" ? "wwn-ZGY9T1U2" : initial === "disk-erase" ? "wwn-ZGY9X5Y6" : undefined;
  if (initial.startsWith("files")) page = "files";
  // "pool-chooser", "pool-cache", "pool-special", "pool-delete": the pools page with that change open.
  const poolPreview = initial.startsWith("pool-") && !["pool-review"].includes(initial) ? initial.slice(5) : undefined;
  if (poolPreview) page = "pools";
  if (member) page = "users";
  if (initial === "devices-setup") page = "devices";
  if (initial.startsWith("network")) page = "network";
  if (initial === "servers-link" || initial === "servers-none") page = "servers";
  const reviews: Record<string, { plan: Record<string, unknown>; page: string; title: string; confirm: string; destructive?: boolean }> = {
    "pool-review": { plan: poolPlan, page: "pools", title: t("pool-review-title", { count: 2, name: "fast" }), confirm: t("pool-create-confirm", { count: 2 }), destructive: true },
    "import-review": { plan: importPlan, page: "import", title: t("import-show-title", { name: "tower" }), confirm: t("import-show") },
    "adopt-review": { plan: adoptPlan, page: "import", title: t("import-adopt-review", { name: "tower" }), confirm: t("import-adopt-confirm") },
    "parity-review": { plan: parityPlan, page: "pools", title: t("array-parity-review", { name: "tower" }), confirm: t("array-parity-confirm"), destructive: true },
    "replace-review": { plan: replacePlan, page: "pools", title: t("pool-replace-review", { name: "tank" }), confirm: t("pool-replace-confirm"), destructive: true },
    "array-replace-review": { plan: arrayReplacePlan, page: "pools", title: t("pool-replace-review", { name: "tower" }), confirm: t("pool-replace-confirm"), destructive: true },
    "cache-review": { plan: cachePlan, page: "pools", title: t("pool-change-cache-title", { name: "tank" }), confirm: t("pool-change-cache-confirm"), destructive: true },
    "erase-review": { plan: erasePlan, page: "pools", title: t("disk-erase-title", { disk: "ST4000VN008" }), confirm: t("disk-erase-confirm"), destructive: true },
    "delete-review": { plan: destroyPlan, page: "pools", title: t("pool-change-delete-title", { name: "tank" }), confirm: t("pool-change-delete-confirm"), destructive: true },
    "app-review": { plan: installPlan, page: "apps", title: t("apps-install-review", { name: "Immich" }), confirm: t("apps-install") },
  };
  const review = reviews[initial] ?? null;
  if (review) page = review.page;
  // Pools after adopting the Unraid array: "pools-array" without parity, "pools-snapraid" with it.
  // Trouble: "pools-troubled" (a lost disk, a locked array, a failed parity update), "import-incomplete" (a missing, encrypted array).
  if (initial === "pools-array" || initial === "pools-snapraid" || initial === "pools-troubled" || initial === "pools-locked") page = "pools";
  if (initial === "import-incomplete" || initial === "import-real") page = "import";
  const storage =
    initial === "pools-locked"
      ? lockedEncrypted()
      : initial === "pools-snapraid"
      ? adopted("snapraid")
      : initial === "pools-array" || initial === "parity-review"
        ? adopted("none")
        : initial === "pools-troubled" || initial === "replace-review" || initial === "array-replace-review"
          ? troubled()
          : initial === "import-incomplete"
            ? incompleteImport()
            : initial === "import-real"
              ? realImports()
              : new URLSearchParams(location.search).has("smart") ? fixtureStorage() : plainStorage;
  if (initial === "apps-store" || initial === "app-details" || initial === "app-manage" || initial === "apps-restored" || initial === "apps-restore-failed") page = "apps";
  if (initial === "user-dialog" || initial === "users-many") page = "users";
  if (initial === "nfs-share" || initial === "tm-share" || initial === "shares-many") page = "shares";
  const demoAccounts =
    initial === "shares-many" || initial === "users-many"
      ? [
          ...accounts,
          { name: "clara", role: "member" as const, totpEnabled: true, sharePassword: true, uid128: "00000000-0000-4000-8000-000000000003" },
          { name: "david", role: "member" as const, totpEnabled: false, sharePassword: false, uid128: "00000000-0000-4000-8000-000000000004" },
          { name: "elena", role: "member" as const, totpEnabled: true, sharePassword: true, uid128: "00000000-0000-4000-8000-000000000005" },
        ]
      : accounts;
  const demoStorage =
    initial === "shares-many" || initial === "users-many"
      ? {
          ...storage,
          pools: [
            ...storage.pools,
            {
              ...storage.pools[0],
              name: "vault",
              sizeBytes: 4_000_000_000_000,
              usedBytes: 1_090_000_000_000,
              path: "/srv/pools/vault",
              encrypted: true,
              locked: true,
              datasets: [
                { name: "vault/documents", path: "/srv/pools/vault/documents", usedBytes: 680_000_000_000, snapshotPolicy: { hourly: 0, daily: 7, weekly: 4, monthly: 6 } },
                { name: "vault/finance", path: "/srv/pools/vault/finance", usedBytes: 410_000_000_000, snapshotPolicy: { hourly: 0, daily: 7, weekly: 4, monthly: 6 } },
              ],
            },
          ],
          shares: [
            {
              ...storage.shares[0],
              access: [
                { user: "anna", level: "write" as const },
                { user: "ben", level: "read" as const },
                { user: "clara", level: "read" as const },
                { user: "david", level: "read" as const },
                { user: "elena", level: "read" as const },
              ],
            },
            storage.shares[1],
            {
              name: "backups",
              path: "/srv/pools/tank/backups",
              source: "tank/backups",
              readOnly: false,
              access: [
                { user: "anna", level: "write" as const },
                { user: "ben", level: "write" as const },
                { user: "clara", level: "write" as const },
              ],
              nfs: null,
              timeMachine: { maxBytes: null },
              guest: null,
              recycleDays: 0, previousVersions: false,
            },
            {
              name: "documents",
              path: "/srv/pools/vault/documents",
              source: "vault/documents",
              readOnly: false,
              access: [{ user: "anna", level: "write" as const }],
              nfs: null,
              timeMachine: null,
              guest: null,
              recycleDays: 0, previousVersions: true,
            },
            {
              name: "old-archive",
              path: "/srv/imports/tower/archive",
              source: "legacy/archive",
              readOnly: true,
              access: [
                { user: "anna", level: "read" as const },
                { user: "ben", level: "read" as const },
              ],
              nfs: null,
              timeMachine: null,
              guest: null,
              recycleDays: 0, previousVersions: false,
            },
          ],
        }
      : storage;
  if (initial === "settings-boot-off" || initial === "settings-agent" || initial.startsWith("updates") || initial.startsWith("settings-")) page = "settings";
  const updateReview = initial === "updates-review" ? updatePlan : initial === "updates-rollback" ? rollbackPlan : null;
  const updateState = initial === "updates-current" ? upToDate : initial === "updates-unsupported" ? unsupported : demoUpdates;
  // Virtual machines: `vms`, `vms-nokvm`, `vm[-TAB]`, `vm-create[-STEP]`, `library[-setup]`, `system-devices`.
  useSource(demoSource({ noKvm: initial === "vms-nokvm", noLibrary: initial === "library-setup" }));
  const vmScreen = initial === "vms" || initial === "vms-nokvm" || initial.startsWith("vm-") || initial === "vm" || initial.startsWith("library");
  if (vmScreen) page = "vms";
  if (initial === "system-devices") page = "system-devices";
  const vmOpen = initial === "vm" || (initial.startsWith("vm-") && !initial.startsWith("vm-create")) ? "win11" : undefined;
  const vmTab = initial.startsWith("vm-create") ? initial.slice(3) : initial.startsWith("library") ? "library" : initial.startsWith("vm-") ? initial.slice(3) : undefined;
</script>

{#if screen === "setup"}
  <Setup code="4821-9930-1274" onsignedin={() => {}} />
{:else if screen.startsWith("restore")}
  <Setup
    code="4821-9930-1274"
    onsignedin={() => {}}
    restoring
    restorePreview={screen === "restore-check" ? { summary: restoreSummary } : screen === "restore-done" ? { summary: restoreSummary, report: restoreReport } : undefined}
  />
{:else if screen === "login"}
  <Login server="tower" onsignedin={() => {}} />
{:else if screen === "code"}
  <Login server="tower" pendingToken="demo" onsignedin={() => {}} />
{:else}
  <AppShell flush={page === "shares" || (page === "users" && !member)}>
    {#snippet sidebar()}
      <Sidebar title="tower" groups={navigation(!member)} bind:selected={page} />
    {/snippet}
    {#snippet trailing()}
      <span class="account">{member ? accounts[1].name : "anna"}</span>
      <IconButton icon="log-out" label={t("sign-out")} />
    {/snippet}
    {#if page === "files"}
      <Files api={demoFiles(screenshotUrl("immich", 0))} preview={initial === "files-preview" ? "preview" : initial === "files-snapshots" ? "snapshots" : initial === "files-delete" ? "delete" : undefined} />
    {:else if member}
      <Users account={{ ...accounts[1], sharePassword: initial !== "account" }} admin={false} onchanged={() => {}} preview={initial === "share-generated" ? "generated" : initial === "share-change" ? "change" : initial === "share-off" ? "off" : undefined} />
    {:else if page === "devices"}
      <Devices admin server="tower" load={async () => (initial === "devices-setup" ? { ...demoDevices, backupsReady: false } : demoDevices)} loadStorage={async () => (initial === "devices-setup" ? storage : { ...storage, backups: "tank/backups" })} />
    {:else if page === "servers"}
      <Servers server="tower" load={async () => (initial === "servers-none" ? { ...demoPeers, peers: [] } : demoPeers)} loadNearby={async () => demoNearby} linkOpen={initial === "servers-link"} />
    {:else if page === "network"}
      <Network
        server="tower"
        load={async () => (initial === "network-pending" ? networkPending : demoNetwork)}
        preview={initial === "network-address" ? "address" : initial === "network-bond" ? "bond" : initial === "network-rename" ? "rename" : initial === "network-renamed" ? "renamed" : initial === "network-share" ? "share" : undefined}
        vpn={{
          load: async () => (initial === "network-vpn-off" ? vpnOff : demoVpn),
          addPeer: async () => vpnAdded,
          preview: initial === "network-vpn-settings" ? { settings: true } : initial === "network-vpn-added" ? { added: vpnAdded } : undefined,
        }}
      />
    {:else if page === "settings"}
      <Settings server="tower" load={async () => ({ timeZone: "Europe/Dublin", timeZones: ["America/New_York", "Europe/Dublin", "UTC"], bootSecurity: initial === "settings-boot-off" ? bootOff : bootOn })} save={async () => {}} loadApps={async () => ({ plainWebPorts: true })} loadAi={async () => ({ available: true, models: ["qwen-32b", "whisper-base"] })} updates={{ load: async () => updateState, check: async () => updateState }} notifications={{ load: async () => demoAgents, preview: initial === "settings-agent" }} powerSection={{ preview: initial === "settings-ups", drives: initial === "settings-power" }} configBackup={{ preview: initial === "settings-backup" }} />
    {:else if page === "vms" && vmScreen}
      <Vms open={vmOpen} screen={vmTab} onnavigate={(next) => (page = next)} />
    {:else if page === "system-devices"}
      <SystemDevices />
    {:else if page === "overview"}
      <Overview {stats} {cpuHistory} {networkHistory} {notifications} onread={() => {}} admin={!member} loadDisks={async () => storage.disks.map((d) => d.disk)} loadStorage={async () => storage} loadApps={async () => demoApps.installed.map((a) => ({ id: a.id, name: a.name, status: a.status, webUrl: a.webUrl, hasIcon: a.hasIcon }))} onnavigate={(next) => { poolTab = next === "disks" ? "disks" : "pools"; page = next === "disks" ? "pools" : next; }} />
    {:else}
      <Workspace {page} account={demoAccounts[0]} {poolTab} {poolPreview} {diskPreview} server="tower" loadStorage={async () => demoStorage} loadAccounts={async () => demoAccounts} loadSnapshots={async () => snapshots} loadSettings={async () => ({ timeZone: "Europe/Dublin", timeZones: ["America/New_York", "Europe/Dublin", "UTC"], bootSecurity: initial === "settings-boot-off" ? bootOff : bootOn })} showApp={initial === "app-details" ? (new URLSearchParams(location.search).get("app") ?? "immich") : undefined} manageApp={initial === "app-manage" ? "jellyfin" : undefined} openUser={initial === "user-dialog" ? "ben" : undefined} openShare={initial === "nfs-share" ? "media" : initial === "tm-share" ? "photos" : undefined} loadApps={async () => (initial === "apps-store" || initial === "app-review" || initial === "app-details" ? { ...demoApps, installed: [] } : demoApps)} loadAppDetails={async (id) => { const found = demoApps.catalogue.find((a) => a.id === id); return found && id !== "immich" ? { id: found.id, name: found.name, version: found.version, description: found.summary, homepage: `https://${found.id}.org`, permissions: found.permissions, gpuAvailable: true, coralAvailable: false, screenshots: 0 } : immichDetails; }} loadAppLogs={async () => ({ logs: "" })} showRestoreFailure={initial === "apps-restore-failed" ? "navidrome" : undefined} loadRestore={async () => (initial === "apps-restored" || initial === "apps-restore-failed" ? { phase: "finished", apps: { audiobookshelf: "queued", navidrome: "failed: command-failed: docker compose pull: lookup ghcr.io: no such host", jellyfin: "running" } } : null)} />
    {/if}
  </AppShell>
  {#if initial === "pairing-code"}
    <PairingCode pending={[demoPairing]} ondismiss={() => {}} />
  {:else if initial === "link-code"}
    <PairingCode pending={[demoLinkPairing]} ondismiss={() => {}} />
  {/if}
  {#if updateReview}
    <Dialog open wide title={initial === "updates-review" ? t("updates-install-title", { sequence: 2 }) : t("updates-roll-back-title")}>
      <PlanReview plan={updateReview} />
      {#snippet actions()}
        <Button autofocus>{t("cancel")}</Button>
        <Button variant={initial === "updates-review" ? "primary" : "destructive"}>{initial === "updates-review" ? t("updates-install-confirm") : t("updates-roll-back-confirm")}</Button>
      {/snippet}
    </Dialog>
  {/if}
  {#if review}
    <Dialog open wide title={review.title}>
      <PlanReview plan={review.plan} />
      {#snippet actions()}
        <Button autofocus>{t("change-back")}</Button>
        <Button variant={review.destructive ? "destructive" : "primary"}>{review.confirm}</Button>
      {/snippet}
    </Dialog>
  {/if}
{/if}

<style>
  .account { color: var(--enz-text-muted); padding-inline: var(--enz-space-3); }
</style>
