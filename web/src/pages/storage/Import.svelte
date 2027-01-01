<script lang="ts">
  import type { ImportCandidate } from "../../lib/api/generated/ImportCandidate";
  import type { LockedDataset } from "../../lib/api/generated/LockedDataset";
  import type { StorageOverview } from "../../lib/api/generated/StorageOverview";
  import { api, ApiFailure } from "../../lib/api/client";
  import { bytes } from "../../lib/format";
  import { t } from "../../lib/i18n";
  import Choice from "../../lib/backups/Choice.svelte";
  import ChangeDialog from "../../lib/storage/ChangeDialog.svelte";
  import PoolChange from "../../lib/storage/PoolChange.svelte";
  import PoolKeys from "../../lib/storage/PoolKeys.svelte";
  import UnlockDialog from "../../lib/storage/UnlockDialog.svelte";
  import { belongsElsewhere } from "../../lib/storage/pools";
  import { roleLabel } from "../../lib/storage/roles";
  import { Badge, Button, Icon, PageHeader, Row, Section, TextField, showToast } from "../../lib/ui";
  import { describe } from "../../lib/errors";
  import { driveName } from "../../lib/storage/drives";

  let { storage, account, onchanged }: { storage: StorageOverview; account: string; onchanged: () => void } = $props();

  let chosen = $state<ImportCandidate | null>(null);
  let importOpen = $state(false);
  let releaseOpen = $state(false);
  let adoptOpen = $state(false);
  let adoptName = $state("");
  let adoptWithout = $state(false);
  let adopted = $state("");
  let filesOpen = $state(false);
  const adoptedPool = $derived(storage.pools.find((p) => p.name === adopted));
  const adoptMissing = $derived((chosen?.missing ?? []).filter((m) => !m.parity).map((m) => m.name));
  const NAME = /^[a-z][a-z0-9_-]{0,31}$/;
  function startAdopt(candidate: ImportCandidate) {
    chosen = candidate;
    adoptName = candidate.importName;
    adoptWithout = false;
    adoptOpen = true;
  }
  let importName = $state("");
  const taken = $derived(new Set([...storage.pools.map((p) => p.name), ...storage.imports.filter((c) => c.imported).map((c) => c.importName)]));
  function nameError(name: string, own?: string): string | undefined {
    if (!name) return undefined;
    if (taken.has(name)) return t("pool-name-taken", { name });
    return name === own || NAME.test(name) ? undefined : t("name-invalid");
  }
  let importUse = $state("look");
  let otherOff = $state(false);
  // Datasets of the pool imported last that stayed closed.
  let outside = $state<{ dataset: string; mountpoint: string }[]>([]);
  const isPool = (candidate: ImportCandidate | null) => candidate?.kind === "zfsPool" || candidate?.kind === "btrfsPool";
  const using = $derived(isPool(chosen) && importUse === "use");
  // Another system's pool can have a name that this server doesn't use.
  $effect(() => {
    if (using && !NAME.test(importName) && (importName === chosen?.name || importName === chosen?.importName))
      importName = importName.toLowerCase().replace(/[^a-z0-9_-]/g, "-").replace(/^[^a-z]+/, "").slice(0, 32) || "pool";
  });
  // The key of an encrypted pool, which the server holds for one import.
  let keyOpen = $state(false);
  let keyId = $state<string>();
  // Set when the chosen pool turned out to need its key during the review.
  let keyResume = $state(false);
  function askKey(candidate: ImportCandidate) {
    chosen = candidate;
    keyResume = false;
    keyOpen = true;
  }
  function refused(error: unknown) {
    if (error instanceof ApiFailure && error.code === "import-key-needed") {
      importOpen = false;
      keyResume = true;
      keyOpen = true;
    } else onchanged();
  }
  const otherHost = $derived(chosen?.otherSystem || t("import-other-unknown"));
  function openImport(candidate: ImportCandidate, key?: string) {
    chosen = candidate;
    keyId = key;
    importName = candidate.importName;
    importUse = candidate.imported || (candidate.adoptable && candidate.otherSystem === null) ? "use" : "look";
    otherOff = false;
    importOpen = true;
  }
  const isCache = $derived(chosen?.kind === "unraidCache");
  const importFacts = $derived(chosen ? [{ label: t("pool-name"), value: chosen.name }, { label: t("disks-title"), value: String(chosen.disks.length) }] : []);
  const disk = (id: string) => storage.disks.find((d) => d.disk.id === id);

  let prepId = $state<string>();
  // An unsuccessful unlock can still open some disks. Close those on
  // Cancel as well, even when the server returned no preparation ID.
  let preview = $state(false);
  $effect(() => {
    if (preview && !adoptOpen && !unlockOpen && !importOpen) {
      preview = false;
      prepId = undefined;
      void api.lockUnraid().then(() => onchanged()).catch((e) => showToast("error", describe(e)));
    }
  });
  let unlockOpen = $state(false);
  let unlockWritable = $state(false);
  function needsUnlock(candidate: ImportCandidate, writable: boolean): boolean {
    return candidate.encrypted && (writable || !candidate.unlocked);
  }
  function startImport(candidate: ImportCandidate) {
    chosen = candidate;
    if (candidate.recoveryKey) askKey(candidate);
    else if (needsUnlock(candidate, false)) {
      unlockWritable = false;
      unlockOpen = true;
    } else openImport(candidate);
  }
  function beginAdopt(candidate: ImportCandidate) {
    if (needsUnlock(candidate, true)) {
      chosen = candidate;
      unlockWritable = true;
      unlockOpen = true;
    } else startAdopt(candidate);
  }
  async function unlocked() {
    onchanged();
    if (!chosen) return;
    if (unlockWritable) startAdopt(chosen);
    else openImport(chosen);
  }
  async function lock() {
    try {
      await api.lockUnraid();
      showToast("success", t("import-locked"));
      onchanged();
    } catch (e) {
      showToast("error", describe(e));
    }
  }
  let datasetOpen = $state(false);
  let lockedDataset = $state<LockedDataset | null>(null);
  const ownDataset = $derived(!!chosen?.recoveryKey && lockedDataset?.name === chosen.importName);
  // Its name on the pool's own system, which a key file from there uses.
  const originalDataset = $derived((chosen?.name ?? "") + (lockedDataset?.name.replace(/^[^/]*/, "") ?? ""));
  const missingReason = (reason: string, detail: string) => t(`import-missing-${reason}`, { detail: detail || "none" });
  function splitName(name: string): [string, string] {
    const at = name.lastIndexOf("_");
    return at > 0 ? [name.slice(0, at).replace(/_/g, " "), name.slice(at + 1)] : [name, ""];
  }
  const unwell = $derived(
    (chosen?.disks ?? [])
      .map(disk)
      .filter((d) => d && (d.disk.health === "attention" || d.disk.health === "failing"))
      .map((d) => d!.disk.serial || driveName(d!.disk, t)),
  );
</script>

<PageHeader title={t("import-title")} description={t("import-description")} />

{#if adoptedPool}
  <Section>
    {#if adoptedPool.foreign}
      <Row icon="hard-drive" title={t("import-adopted-title", { name: adoptedPool.name })} subtitle={t("import-pool-next")} />
      {#each outside as o (o.dataset)}
        <Row icon="info" title={belongsElsewhere(o.mountpoint) ? t("dataset-outside", { name: o.dataset, path: o.mountpoint }) : t("dataset-closed", { name: o.dataset })} />
      {/each}
    {:else}
      <Row icon="users" title={t("import-adopted-title", { name: adoptedPool.name })} subtitle={t("import-adopted-files")}>
        {#snippet trailing()}<Button onclick={() => (filesOpen = true)}>{t("import-adopted-files-action")}</Button>{/snippet}
      </Row>
    {/if}
    {#if adoptedPool.encrypted && adoptedPool.kind !== "array"}
      <PoolKeys pool={adoptedPool} tpmReady={storage.tpmReady} {onchanged} />
    {/if}
  </Section>
{/if}

{#if storage.imports.length === 0}
  <Section>
    <Row icon="hard-drive-download" title={t("import-none")} subtitle={t("import-none-hint")} />
  </Section>
{/if}

{#each storage.imports as candidate (candidate.id)}
  <Section
    title={t(candidate.kind === "unraidCache" ? "import-cache-found" : candidate.kind === "unraidArray" ? "import-unraid-found" : candidate.kind === "lvmVolumeGroup" ? "import-lvm-found" : candidate.kind === "encryptedDisks" ? "import-encrypted-found" : candidate.kind === "btrfsPool" ? "import-btrfs-found" : "import-zfs-found", { name: candidate.name })}
    description={t("import-counts", {
      data: candidate.disks.length + candidate.missing.filter((m) => !m.parity).length,
      missing: candidate.missing.filter((m) => !m.parity).length,
      untouched: candidate.untouchedDisks.length,
      gone: candidate.missing.filter((m) => m.parity).length,
    })}
  >
    {#each candidate.disks as id (id)}
      {@const d = disk(id)}
      {#if d}
        {@const role = roleLabel(d.role)}
        {@const unwell = d.disk.health === "attention" || d.disk.health === "failing"}
        <Row
          icon="hard-drive"
          title={driveName(d.disk, t)}
          subtitle={[d.disk.serial, bytes(d.disk.sizeBytes), ...(unwell ? d.disk.healthNotes : [])].filter(Boolean).join(" · ")}
        >
          {#snippet trailing()}
            {#if unwell}<Badge tone={d.disk.health === "failing" ? "error" : "warning"}>{t(`health-${d.disk.health}`)}</Badge>{/if}
            {#if candidate.kind !== "encryptedDisks"}<Badge>{role.label}</Badge>{/if}
          {/snippet}
        </Row>
      {/if}
    {/each}
    {#each candidate.untouchedDisks as id (id)}
      {@const d = disk(id)}
      {#if d}
        <Row icon="lock" title={driveName(d.disk, t)} subtitle={`${d.disk.serial} · ${bytes(d.disk.sizeBytes)}`}>
          {#snippet trailing()}<Badge>{t("import-untouched")}</Badge>{/snippet}
        </Row>
      {/if}
    {/each}
    {#each candidate.missing as m (m.name)}
      {@const [model, serial] = splitName(m.name)}
      {#if m.parity}
        <Row icon="hard-drive" title={model} subtitle={[serial, t("import-missing-parity")].filter(Boolean).join(" · ")}>
          {#snippet trailing()}<Badge>{t("import-not-connected")}</Badge>{/snippet}
        </Row>
      {:else}
        <Row title={model} subtitle={[serial, missingReason(m.reason, m.detail)].filter(Boolean).join(" · ")}>
          {#snippet leading()}<span class="warn-icon"><Icon name="triangle-alert" size={18} /></span>{/snippet}
          {#snippet trailing()}<Badge tone="warning">{t(m.reason === "missing" ? "import-missing" : "import-unusable")}</Badge>{/snippet}
        </Row>
      {/if}
    {/each}
    {#each candidate.notes.filter((n) => n.id !== "missing-disks" && !(n.id === "parity-untouched" && candidate.untouchedDisks.length === 0)) as note, i (i)}
      <Row icon="info" title={t(`import-note-${note.id}`, { value: note.value })}>
        {#snippet trailing()}{#if note.id === "system-pool"}<Badge>{t("import-system-badge")}</Badge>{/if}{/snippet}
      </Row>
    {/each}
    {#if candidate.missing.some((m) => !m.parity) && !candidate.imported}
      <Row title={t("import-adopt-incomplete-title")} subtitle={t("import-adopt-incomplete")}>
        {#snippet leading()}<span class="warn-icon"><Icon name="triangle-alert" size={18} /></span>{/snippet}
      </Row>
    {/if}
    {#if candidate.kind === "encryptedDisks"}
      <Row icon="info" title={t("import-key-hint")} />
    {/if}
    {#if candidate.encrypted}
      <Row icon={candidate.unlocked ? "lock-open" : "lock"} title={t("import-encrypted")} subtitle={t(candidate.unlocked ? `import-unlocked-${candidate.unlocked}` : "import-encrypted-hint")}>
        {#snippet trailing()}
          {#if candidate.unlocked && !candidate.imported}<Button target={candidate.name} variant="ghost" onclick={lock}>{t("import-lock")}</Button>{/if}
        {/snippet}
      </Row>
    {/if}
    {#each candidate.lockedDatasets as locked (locked.name)}
      <Row
        icon="lock"
        title={locked.name}
        subtitle={t(locked.children ? "import-dataset-locked-children" : "import-dataset-locked", { children: locked.children })}
      >
        {#snippet trailing()}
          <Button onclick={() => { chosen = candidate; lockedDataset = locked; datasetOpen = true; }}>{t("import-dataset-unlock")}</Button>
        {/snippet}
      </Row>
    {/each}
    {#if candidate.imported}
      <Row icon="folder-lock" title={t("import-shared-as", { shares: candidate.shares.join(", ") || "–" })}>
        {#snippet trailing()}<Badge tone="success">{t("import-read-only")}</Badge>{/snippet}
      </Row>
      {#if candidate.adoptRefused}<Row icon="info" title={t(`import-refused-${candidate.adoptRefused}`)} />{/if}
    {/if}
    <div class="footer">
      {#if candidate.kind === "encryptedDisks"}
        <Button variant="primary" icon="lock-open" onclick={() => askKey(candidate)}>{t("import-key-open")}</Button>
      {:else if candidate.imported}
        <Button target={candidate.name} onclick={() => { chosen = candidate; releaseOpen = true; }}>{t("import-release")}</Button>
        {#if candidate.adoptable}
          <Button target={candidate.name} variant="primary" icon="hard-drive" onclick={() => startImport(candidate)}>{t("import-pool-use")}</Button>
        {/if}
      {:else}
        {#if candidate.kind === "unraidArray" || candidate.kind === "unraidCache"}
          <Button target={candidate.name} disabled={!candidate.importable} onclick={() => beginAdopt(candidate)}>{t("import-adopt")}</Button>
        {/if}
        {#if candidate.kind !== "unraidCache"}
          <Button target={candidate.name} variant={candidate.notes.some((n) => n.id === "system-pool") ? "default" : "primary"} icon={isPool(candidate) ? "hard-drive-download" : "eye"} disabled={!candidate.importable} onclick={() => startImport(candidate)}>
            {t(isPool(candidate) ? "import-pool" : "import-show")}
          </Button>
        {/if}
      {/if}
    </div>

  </Section>
{/each}

{#if adoptedPool}
  <PoolChange bind:open={filesOpen} mode="files-open" pool={adoptedPool} {storage} {onchanged} />
{/if}

<ChangeDialog
  bind:open={importOpen}
  icon={using ? "hard-drive" : "eye"}
  facts={[...importFacts, { label: t("ops-access"), value: t(using ? "access-write" : "import-read-only") }]}
  title={t(isPool(chosen) ? "import-pool-title" : "import-show-title", { name: chosen?.name ?? "" })}
  reviewTitle={t(using ? "import-pool-review" : "import-show-title", { name: using ? importName : (chosen?.name ?? "") })}
  confirm={t(using ? "import-pool-confirm" : "import-show")}
  done={t(using ? "import-pool-done" : "import-shown", { name: using ? importName : (chosen?.name ?? "") })}
  form={isPool(chosen) ? poolForm : undefined}
  request={() => {
    if (!chosen) return null;
    const own = chosen.kind === "zfsPool" && (chosen.imported || !using) ? (chosen.imported ? chosen.importName : chosen.name) : undefined;
    const named = importName && (importName === own || !nameError(importName, own));
    const key = keyId ? { prepId: keyId } : {};
    if (using) {
      const other = chosen.otherSystem !== null;
      return named && NAME.test(importName) && (!other || otherOff) ? { operation: "pool-import", params: { ...key, candidate: chosen.id, name: importName, ...(other ? { otherSystem: chosen.otherSystem } : {}) } } : null;
    }
    const params = { ...key, candidate: chosen.id, readers: [account] };
    if (chosen.kind !== "zfsPool") return { operation: "import-readonly", params };
    return named ? { operation: "import-readonly", params: { ...params, name: importName } } : null;
  }}
  onrefused={refused}
  ondone={(op) => {
    preview = false;
    if (using) {
      adopted = importName;
      outside = (op.result as { outside?: typeof outside } | null)?.outside ?? [];
    }
    onchanged();
  }}
/>
{#snippet poolForm()}
  {@const own = chosen?.imported ? chosen.importName : using ? undefined : chosen?.name}
  <div class="form">
    {#if !chosen?.imported}
      <div class="choices">
        <Choice bind:picked={importUse} name="import-use" value="use" icon="hard-drive" title={t("import-pool-use")} text={t(chosen?.adoptRefused ? `import-refused-${chosen.adoptRefused}` : "import-pool-use-hint")} disabled={!chosen?.adoptable} />
        <Choice bind:picked={importUse} name="import-use" value="look" icon="eye" title={t("import-pool-look")} text={t("import-pool-look-hint")} />
      </div>
    {:else}
      <p class="intro">{t("import-pool-use-hint")}</p>
    {/if}
    {#if using || chosen?.kind === "zfsPool"}
      <TextField label={t("pool-name")} bind:value={importName} hint={t("name-hint")} error={importName === own ? undefined : nameError(importName, own)} />
      {#if !using}<p class="intro">{t("import-name-temporary", { name: chosen?.name ?? "" })}</p>{/if}
    {/if}
    {#if using && chosen?.otherSystem !== null}
      <p class="warning"><Icon name="triangle-alert" size={16} /><span>{t("import-other-system", { host: otherHost })}</span></p>
      <label class="check"><input type="checkbox" bind:checked={otherOff} /><span>{t("import-other-off", { host: otherHost })}</span></label>
    {/if}
  </div>
{/snippet}
<ChangeDialog
  icon="hard-drive"
  bind:open={releaseOpen}
  title={t("import-release-title", { name: chosen?.name ?? "" })}
  confirm={t("import-release")}
  done={t("import-released", { name: chosen?.name ?? "" })}
  request={() => (chosen ? { operation: "import-release", params: { candidate: chosen.id } } : null)}
  ondone={onchanged}
/>

<ChangeDialog
  bind:open={adoptOpen}
  icon="hard-drive"
  facts={[...importFacts, { label: t("ops-access"), value: t("access-write") }]}
  title={t("import-adopt-title", { name: chosen?.name ?? "" })}
  reviewTitle={t(isCache ? "import-cache-review" : "import-adopt-review", { name: adoptName })}
  confirm={t("import-adopt-confirm")}
  done={t(isCache ? "import-cache-adopted" : "import-adopted", { name: adoptName })}
  request={() =>
    chosen && adoptName && !nameError(adoptName) && (!adoptMissing.length || adoptWithout)
      ? { operation: isCache ? "cache-adopt" : "import-adopt", params: { prepId, candidate: chosen.id, name: adoptName, access: [{ user: account, level: "write" }], ...(isCache ? {} : { without: adoptMissing }) } }
      : null}
  ondone={() => {
    adopted = adoptName;
    onchanged();
  }}
>
  {#snippet form()}
    <div class="form">
      <p class="intro">{t(isCache ? "import-cache-intro" : "import-adopt-intro")}</p>
      {#if isCache}<p class="intro">{t("import-cache-apps")}</p>{/if}
      {#if unwell.length}
        <p class="warning"><Icon name="triangle-alert" size={16} /><span>{t("import-adopt-unwell", { disks: unwell.join(", "), count: unwell.length })}</span></p>
      {/if}
      <TextField label={t("pool-name")} bind:value={adoptName} hint={t("name-hint")} error={nameError(adoptName)} />
      {#if adoptMissing.length}
        <p class="warning"><Icon name="triangle-alert" size={16} /><span>{t("import-adopt-without-hint")}</span></p>
        <label class="check"><input type="checkbox" bind:checked={adoptWithout} /><span>{t("import-adopt-without", { disks: adoptMissing.join(", ") })}</span></label>
      {/if}
    </div>
  {/snippet}
</ChangeDialog>

<UnlockDialog
  bind:open={keyOpen}
  title={chosen?.name ? t("import-unlock-title", { name: chosen.name }) : t("import-key-title")}
  body={t("import-key-body")}
  confirm={t("import-unlock")}
  label={t(chosen?.kind === "zfsPool" ? "boot-recovery-key" : "pool-key-or-passphrase")}
  hint=""
  unlock={async (secret) => {
    const found = await api.importKey(chosen?.id ?? "", secret);
    const kept = { name: importName, off: otherOff };
    openImport(found.candidate, found.prepId);
    if (keyResume) {
      importName = kept.name;
      otherOff = kept.off;
      importUse = "use";
    }
  }}
/>

<UnlockDialog
  bind:open={datasetOpen}
  title={t("import-dataset-unlock-title", { name: lockedDataset?.name ?? "" })}
  body={ownDataset ? t("import-key-body") : t(lockedDataset?.keyFormat === "hex" ? "import-dataset-unlock-key" : "import-dataset-unlock-passphrase")}
  confirm={t("import-unlock")}
  label={t(ownDataset ? "boot-recovery-key" : lockedDataset?.keyFormat === "hex" ? "unlock-key" : "unlock-passphrase")}
  hint={ownDataset ? "" : t(lockedDataset?.keyFormat === "hex" ? "unlock-key-hint" : "unlock-dataset-passphrase-hint")}
  keyFile={lockedDataset?.keyFormat === "hex"}
  validate={(secret) => {
    // TrueNAS's exported key file: JSON mapping dataset names to keys.
    if (!secret.trim().startsWith("{")) return null;
    try {
      const keys = JSON.parse(secret);
      return lockedDataset && typeof (keys[lockedDataset.name] ?? keys[originalDataset]) === "string" ? null : t("unlock-key-file-wrong", { name: lockedDataset?.name ?? "" });
    } catch {
      return t("unlock-key-file-unreadable");
    }
  }}
  unlock={(secret) => {
    const typed = lockedDataset?.keyFormat === "passphrase" && !secret.trim().startsWith("{");
    return api.unlockDataset(lockedDataset?.name ?? "", typed ? secret : secret.trim());
  }}
  ondone={onchanged}
/>

<UnlockDialog
  bind:open={unlockOpen}
  title={t("import-unlock-title", { name: chosen?.name ?? "" })}
  body={t(unlockWritable ? "import-unlock-adopt" : "import-unlock-import")}
  confirm={t("import-unlock")}
  unlock={async (passphrase) => {
    preview = true;
    const result = await api.unlockUnraid(passphrase, unlockWritable);
    prepId = result.prepId;
    return result;
  }}
  ondone={unlocked}
/>

<style>
  .warn-icon { display: flex; justify-content: center; width: 24px; color: var(--enz-tone-warning-fg); }
  .form { display: flex; flex-direction: column; gap: var(--enz-space-6); color: var(--enz-text); }
  .choices { display: grid; gap: var(--enz-space-3); }
  .intro { margin: 0; color: var(--enz-text-muted); }
  .warning { margin: 0; display: flex; gap: var(--enz-space-3); align-items: flex-start; padding: var(--enz-space-4) var(--enz-space-5); border-radius: var(--enz-shape-row); background: var(--enz-warning-soft); color: var(--enz-tone-warning-fg); }
  .warning :global(.icon) { flex: none; margin-top: 2px; }
  .check { display: flex; gap: var(--enz-space-3); align-items: flex-start; }
  .footer { display: flex; justify-content: flex-end; gap: var(--enz-space-4); padding: var(--enz-space-3) var(--enz-space-5) 0 0; }
</style>
