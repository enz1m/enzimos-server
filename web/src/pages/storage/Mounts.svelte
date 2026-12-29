<script lang="ts">
  import { onMount } from "svelte";
  import { api } from "../../lib/api/client";
  import type { StorageDisk } from "../../lib/api/generated/StorageDisk";
  import { describe } from "../../lib/errors";
  import { bytes } from "../../lib/format";
  import { t } from "../../lib/i18n";
  import { Badge, Button, Dialog, Row, Section, SelectField, Switch, TextField } from "../../lib/ui";
  import { pollVisible } from "../../lib/poll";
  import { driveName } from "../../lib/storage/drives";

  type Mount = {
    name: string; kind: string; disk: string; server: string; share: string; path: string;
    write: boolean; smb: string; nfs: string; filesystem: string; mounted: boolean;
    online: boolean; error: string; generation: string; needsCredentials: boolean;
  };
  let { disks, onchanged }: { disks: StorageDisk[]; onchanged: () => void } = $props();
  let identities = $state<Record<string,string>>({});
  let mounts = $state<Mount[]>([]);
  let kind = $state("smb");
  let name = $state("");
  let device = $state("");
  let server = $state("");
  let share = $state("");
  let username = $state("");
  let password = $state("");
  let smb = $state("");
  let nfs = $state("");
  let write = $state(false);
  let busy = $state(false);
  let opened = $state(false);
  let error = $state("");
  let refreshError = $state("");
  let message = $state("");
  const available = $derived(disks.flatMap(({disk, role, identityShared, byId}) =>
    role.kind === "plainData" && ["ext4","ntfs","exfat","btrfs","xfs"].includes(role.filesystem)
      && identities[disk.id] && !identityShared && byId && !disk.id.startsWith("name-") && !mounts.some(m => m.disk === disk.id)
      ? [{value:disk.id, label:[role.label || driveName(disk, t), disk.serial, bytes(disk.sizeBytes), role.filesystem, t("health-"+disk.health)].filter(Boolean).join(" · ")}] : []));
  const sources = $derived([
    ...(available.length ? [{ value:"local", label:t("mount-local") }] : []),
    { value:"smb", label:"SMB 3.1.1" }, { value:"nfs", label:"NFSv4" },
  ]);
  let generation = 0;
  async function refresh() {
    const current = ++generation;
    try {
      const result = await api.mounts<{mounts: Mount[]; identities: Record<string,string>}>("list");
      if (current === generation) { mounts = result.mounts; identities = result.identities ?? {}; refreshError = ""; }
    } catch (e) { if (current === generation) refreshError = describe(e); }
  }
  onMount(() => {
    void refresh();
    return pollVisible(() => { if (!busy && !opened) void refresh(); }, 15000);
  });
  function add() {
    ++generation;
    device = available[0]?.value ?? "";
    kind = device ? "local" : "smb";
    name = server = share = username = password = smb = nfs = message = error = "";
    write = false;
    opened = true;
  }
  $effect(() => { if (!opened || kind !== "smb") password = ""; });
  async function change(remove?: Mount) {
    if (busy) return;
    busy = true;
    message = error = "";
    try {
      if (remove) {
        const { note } = await api.mounts<{note?: string}>("eject", {name: remove.name, generation: remove.generation});
        message = note ?? t(remove.kind === "local" ? "mount-released" : "mount-removed");
      } else {
        const source = kind === "local" ? {disk:device, identity:identities[device], nfs} : {server, share, ...(kind === "smb" ? {username,password} : {})};
        await api.mounts("mount", {name,kind,smb,write,...source});
      }
      opened = false;
      await refresh();
      onchanged();
    } catch (e) { error = describe(e); }
    finally { password = ""; busy = false; }
  }
</script>

<Section title={t("mount-title")} description={t("mount-description")}>
  {#snippet actions()}
    <Button disabled={busy} onclick={add}>{t("mount-add")}</Button>
  {/snippet}
  {#each mounts as m (m.name)}
    {@const local = m.kind === "local"}
    {@const source = local ? m.filesystem + " · " + m.disk : m.server + (m.kind === "smb" ? "/" : "") + m.share}
    <Row icon="hard-drive" title={m.name}
      subtitle={[source, m.path, t(m.write ? "mount-write" : "share-read-only"), m.smb && "SMB · "+m.smb, m.nfs && "NFS · "+m.nfs, m.write && !m.smb && !m.nfs && t("mount-target")].filter(Boolean).join(" · ")}>
      {#snippet trailing()}
        <Badge tone={m.online && !m.error ? "success" : "warning"}>{t(m.needsCredentials ? "mount-credentials" : m.error ? "mount-attention" : m.online ? "mount-online" : local ? "mount-missing" : "mount-retry")}</Badge>
        <Button disabled={busy} onclick={() => change(m)}>{t(local ? "mount-eject" : "mount-disconnect")}</Button>
      {/snippet}
    </Row>
    {#if m.error}<p role="alert">{m.error}</p>{/if}
  {:else}
    <Row icon="hard-drive" title={t("mount-empty")} subtitle={t("mount-supported")} />
  {/each}
  {#if message}<p role="status">{message}</p>{/if}
  {#if !opened && (error || refreshError)}<p role="alert">{error || refreshError}</p>{/if}
</Section>

<Dialog bind:open={opened} title={t("mount-add")} dismissible={!busy} icon={kind === "local" ? "hard-drive" : "network"} facts={[
  { label: t("mount-kind"), value: sources.find((s) => s.value === kind)?.label ?? "" },
  { label: t("ops-access"), value: t(write ? "mount-write" : "share-read-only") },
]}>
  <div class="fields">
    <SelectField label={t("mount-kind")} bind:value={kind} options={sources} />
    <TextField label={t("mount-name")} need={!name.trim()} bind:value={name} />
    {#if kind === "local"}
      <div class="full"><SelectField label={t("mount-disk")} need={!available.some(d => d.value === device)} bind:value={device} options={available} /></div>
    {:else}
      <TextField label={t("mount-server")} need={!server.trim()} bind:value={server} />
      <TextField label={t(kind === "smb" ? "mount-share" : "mount-export")} need={!share.trim()} bind:value={share} />
      {#if kind === "smb"}
        <TextField label={t("mount-user")} need={!username.trim()} bind:value={username} autocomplete="off" />
        <TextField label={t("mount-password")} type="password" need={!password} bind:value={password} autocomplete="new-password" />
      {/if}
    {/if}
    <p class="full">{t(kind === "local" ? "mount-local-help" : "mount-remote-help")}</p>
    <div class="full access">{t("mount-write")} <Switch label={t("mount-write")} bind:checked={write}/></div>
    {#if write}<p class="full">{t("mount-warning")}</p>{/if}
    <TextField label={t("mount-smb")} bind:value={smb} />
    {#if kind === "local"}<TextField label={t("mount-nfs")} bind:value={nfs} />{/if}
    <p class="full">{t("mount-publish")} {kind === "local" ? t("mount-nfs-warning") : ""}</p>
    {#if error}<p class="full" role="alert">{error}</p>{/if}
  </div>
  {#snippet actions()}
    <Button disabled={busy} onclick={() => opened = false}>{t("cancel")}</Button>
    <Button variant={write ? "destructive" : "primary"} disabled={busy} invalid={!name.trim() || (kind === "local" ? !available.some(d => d.value === device) : !server.trim() || !share.trim() || (kind === "smb" && (!username.trim() || !password)))} onclick={() => change()}>{t(busy ? "mount-working" : write ? "mount-rw" : "mount-ro")}</Button>
  {/snippet}
</Dialog>
<style>
  .fields { display:grid; grid-template-columns:repeat(auto-fit,minmax(min(100%,185px),1fr)); gap:var(--enz-space-6); }
  .full { grid-column:1/-1; }
  .access { display:flex; align-items:center; justify-content:space-between; }
  p { color:var(--enz-text-muted); margin:0; font-size:var(--enz-text-footnote); }
  p[role="alert"] { color:var(--enz-error); }
</style>
