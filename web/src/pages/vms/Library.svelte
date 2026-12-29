<script lang="ts">
  import { homeLabel, homeOptions, type Home } from "../../lib/storage/WorkloadHomes.svelte";
  // Installer images and GPU option ROMs, on a pool dataset the dashboard
  // writes into. Every image shows the SHA-256 the server computed.
  import { onMount } from "svelte";
  import { request } from "../../lib/api/client";
  import type { IsoImage } from "../../lib/api/generated/IsoImage";
  import type { IsoLibrary } from "../../lib/api/generated/IsoLibrary";
  import { describe } from "../../lib/errors";
  import { binaryBytes, relativeTime } from "../../lib/format";
  import { askBeforeLeaving, holdTab } from "../../lib/leaving.svelte";
  import { t } from "../../lib/i18n";
  import ChangeDialog from "../../lib/storage/ChangeDialog.svelte";
  import { Badge, Button, Dialog, Meter, Question, Row, Section, SelectField, TextField, showToast } from "../../lib/ui";
  import { source } from "../../lib/vms/source";
  import "../../lib/vms/vms.css";
  import { pollVisible } from "../../lib/poll";

  let { library, pools, homes = [], onchanged }: { library: IsoLibrary | null; pools: string[]; homes?: Home[]; onchanged: () => void } = $props();
  let seedOpen = $state(false), user = $state(""), key = $state(""), making = $state(false);
  async function seed() {
    making = true;
    try {
      const image = await request<IsoImage>("POST", "/vms/seed", { user, key });
      showToast("success", image.name + " added. Attach it as the installer ISO.");
      key = "";
      seedOpen = false;
      onchanged();
    } catch (e) {
      showToast("error", "Could not create seed", describe(e));
    } finally { making = false; }
  }
  let setupOpen = $state(false);
  let pool = $state("");
  let downloadOpen = $state(false);
  let url = $state("");
  let fileName = $state("");
  let sha = $state("");
  let downloadError = $state("");
  let uploads = $state<{ name: string; sent: number; total: number }[]>([]);
  let removeOpen = $state(false);
  let removing = $state<{ image: IsoImage; rom: boolean } | null>(null);
  let input = $state<HTMLInputElement>();
  let romInput = $state<HTMLInputElement>();
  const ISO = /^[A-Za-z0-9][A-Za-z0-9._+-]{0,123}\.(iso|raw|img|qcow2|vmdk|vhdx)$/i;

  onMount(() => {
    return pollVisible(() => {
      if (library?.transfers.some((x) => x.state !== "failed")) onchanged();
    }, 2000);
  });

  $effect(() => {
    if (!fileName && url) {
      const last = url.split(/[?#]/)[0].split("/").pop() ?? "";
      if (ISO.test(last)) fileName = last;
    }
  });

  askBeforeLeaving(() => (uploads.length ? { title: t("leave-upload-title"), text: t("leave-upload-text"), confirm: t("leave-page") } : null));

  async function upload(files: FileList | null | undefined, rom = false) {
    for (const file of Array.from(files ?? [])) {
      const name = file.name.replace(/[^A-Za-z0-9._+-]/g, "-");
      const path = rom ? `vbios/${name}` : name;
      if (rom ? !/\.rom$/i.test(name) : !ISO.test(name)) {
        showToast("error", t(rom ? "vm-lib-rom-invalid-name" : "vm-lib-iso-invalid-name", { name: file.name }));
        continue;
      }
      uploads = [...uploads, { name, sent: 0, total: file.size }];
      const release = holdTab();
      try {
        const image = await source.upload(path, file, (sent, total) => (uploads = uploads.map((u) => (u.name === name ? { ...u, sent, total } : u))));
        showToast("success", t("vm-lib-uploaded", { name }), image?.sha256 ? `SHA-256 ${image.sha256}` : undefined);
      } catch (e) {
        showToast("error", t("vm-lib-upload-failed", { name }), describe(e));
      } finally {
        release();
        uploads = uploads.filter((u) => u.name !== name);
        onchanged();
      }
    }
  }

  async function download() {
    downloadError = "";
    try {
      await source.download({ url: url.trim(), name: fileName.trim(), sha256: sha.trim().toLowerCase() });
      downloadOpen = false;
      onchanged();
    } catch (e) {
      downloadError = describe(e);
    }
  }
  async function retry(address: string, name: string, expected: string) {
    try {
      await source.download({ url: address, name, sha256: expected });
      onchanged();
    } catch (e) {
      showToast("error", t("vm-lib-retry-failed", { name }), describe(e));
    }
  }
  async function remove() {
    if (!removing) return;
    try {
      await source.removeImage(removing.rom ? `vbios/${removing.image.name}` : removing.image.name);
      removeOpen = false;
      onchanged();
    } catch (e) {
      showToast("error", t("vm-lib-remove-failed"), describe(e));
    }
  }

  const validAddress = $derived(/^https?:\/\/\S+$/.test(url.trim()) && URL.canParse(url.trim()));
  const validDownload = $derived(validAddress && ISO.test(fileName.trim()) && (!sha.trim() || /^[0-9a-fA-F]{64}$/.test(sha.trim())));
</script>

{#if !library?.dataset}
  <Section title={t("vm-lib-title")}>
    <Row icon="archive" title={t("vm-lib-setup-title")} subtitle={pools.length ? t("vm-lib-setup-hint") : t("vm-lib-need-pool")}>
      {#snippet trailing()}<Button variant="primary" disabled={!pools.length} onclick={() => { pool = homeOptions(homes, pools)[0]?.value ?? ""; setupOpen = true; }}>{t("vm-lib-setup")}</Button>{/snippet}
    </Row>
  </Section>
{:else}
  <Section title={t("vm-lib-images", { count: library.images.length })} description={t("vm-lib-description", { dataset: library.dataset.split("/").map((part, i) => (i === 0 ? homeLabel(homes, part) : part)).join("/"), free: binaryBytes(library.freeBytes) })}>
    {#each library.transfers as x (x.name)}
      <Row icon="download" title={x.name} subtitle={x.state === "failed" ? x.error || t("vm-lib-failed-unknown") : x.state === "verifying" ? t("vm-lib-verifying") : t("vm-lib-progress", { received: binaryBytes(x.receivedBytes), total: x.totalBytes ? binaryBytes(x.totalBytes) : "?" })}>
        {#snippet trailing()}
          {#if x.state === "failed"}
            <Badge tone="error">{t("vm-lib-failed")}</Badge>
            {#if x.source.startsWith("http")}<Button onclick={() => retry(x.source, x.name, x.expectedSha256)}>{t("vm-lib-retry")}</Button>{/if}
          {:else if x.totalBytes}<span class="meter"><Meter label={x.name} value={x.receivedBytes} max={x.totalBytes} /></span>{:else}<Badge tone="accent">{t("vm-lib-downloading")}</Badge>{/if}
        {/snippet}
      </Row>
    {/each}
    {#each uploads as u (u.name)}
      <Row icon="hard-drive-download" title={u.name} subtitle={t("vm-lib-uploading", { sent: binaryBytes(u.sent), total: binaryBytes(u.total) })}>
        {#snippet trailing()}<span class="meter"><Meter label={u.name} value={u.sent} max={u.total || 1} /></span>{/snippet}
      </Row>
    {/each}
    {#if library.images.length === 0 && library.transfers.length === 0 && uploads.length === 0}
      <Row icon="archive" title={t("vm-lib-empty")} subtitle={t("vm-lib-empty-hint")} />
    {/if}
    {#each library.images as image (image.name)}
      <div class="image">
        <Row icon="archive" title={image.name} subtitle={[binaryBytes(image.sizeBytes), relativeTime(image.addedAt), image.usedBy.length ? t("vm-lib-in-use", { vms: image.usedBy.join(", ") }) : ""].filter(Boolean).join(" · ")}>
          {#snippet trailing()}
            {#if !image.usedBy.length}<Button variant="ghost" icon="trash-2" onclick={() => { removing = { image, rom: false }; removeOpen = true; }}>{t("vm-remove")}</Button>{/if}
          {/snippet}
        </Row>
        <details class="sha">
          <summary>{t("vm-lib-details")}</summary>
          <p><span class="label">SHA-256</span> <span class="vm-mono">{image.sha256}</span>{#if image.source.startsWith("http")}<br /><span class="label">{t("vm-lib-source")}</span> <span class="vm-mono">{image.source}</span>{/if}</p>
        </details>
      </div>
    {/each}
    <div class="vm-footer">
      <Button variant="ghost" onclick={() => seedOpen = !seedOpen}>Cloud-init seed</Button>
      <input bind:this={input} type="file" accept=".iso,.raw,.img,.qcow2,.vmdk,.vhdx" multiple hidden onchange={(e) => { upload(e.currentTarget.files); e.currentTarget.value = ""; }} />
      <Button variant="ghost" icon="download" onclick={() => { url = ""; fileName = ""; sha = ""; downloadError = ""; downloadOpen = true; }}>{t("vm-lib-download-from")}</Button>
      <Button variant="ghost" icon="plus" onclick={() => input?.click()}>{t("vm-lib-upload")}</Button>
    </div>
    {#if seedOpen}
      <div class="vm-form pad" data-form>
        <TextField label="Linux username" bind:value={user} hint="Creates an account with passwordless sudo on a cloud-ready guest." />
        <TextField label="SSH public key" placeholder="ssh-ed25519 …" bind:value={key} />
        <Button disabled={making} invalid={!user.trim() || !key.trim()} onclick={seed}>Create NoCloud ISO</Button>
      </div>
    {/if}
  </Section>

  <Section title={t("vm-lib-roms", { count: library.roms.length })} description={t("vm-lib-roms-hint")}>
    {#if library.roms.length === 0}<Row icon="cpu" title={t("vm-lib-roms-empty")} />{/if}
    {#each library.roms as rom (rom.name)}
      <div class="image">
        <Row icon="cpu" title={rom.name} subtitle={[binaryBytes(rom.sizeBytes), rom.usedBy.length ? t("vm-lib-in-use", { vms: rom.usedBy.join(", ") }) : ""].filter(Boolean).join(" · ")}>
          {#snippet trailing()}{#if !rom.usedBy.length}<Button variant="ghost" icon="trash-2" onclick={() => { removing = { image: rom, rom: true }; removeOpen = true; }}>{t("vm-remove")}</Button>{/if}{/snippet}
        </Row>
        <details class="sha">
          <summary>{t("vm-lib-details")}</summary>
          <p><span class="label">SHA-256</span> <span class="vm-mono">{rom.sha256}</span></p>
        </details>
      </div>
    {/each}
    <div class="vm-footer">
      <input bind:this={romInput} type="file" accept=".rom" hidden onchange={(e) => { upload(e.currentTarget.files, true); e.currentTarget.value = ""; }} />
      <Button variant="ghost" icon="plus" onclick={() => romInput?.click()}>{t("vm-lib-rom-upload")}</Button>
    </div>
  </Section>
{/if}

<ChangeDialog datasetName={name => homeLabel(homes, name)} icon="archive" bind:open={setupOpen} facts={[{ label: t("vm-pool"), value: homeLabel(homes, pool) }]} title={t("vm-lib-setup-title")} confirm={t("vm-lib-setup")} done={t("vm-lib-ready")} request={() => (pool ? { operation: "vm-library-setup", params: { pool } } : null)} ondone={onchanged}>
  {#snippet form()}
    <div class="vm-form"><SelectField label={t("vm-pool")} bind:value={pool} options={homeOptions(homes, pools)} hint={t("vm-lib-setup-pool-hint")} /></div>
  {/snippet}
</ChangeDialog>

<Dialog submitOnEnter bind:open={downloadOpen} icon="download" title={t("vm-lib-download-title")}>
  <div class="vm-form">
    <TextField type="url" label={t("vm-lib-url")} need={!validAddress} bind:value={url} placeholder="https://…"
      error={url.trim() && !validAddress ? t("vm-lib-url-invalid") : undefined} />
    <TextField label={t("vm-lib-file-name")} need={!ISO.test(fileName.trim())} bind:value={fileName} hint={t("vm-lib-file-name-hint")} />
    <TextField label={t("vm-lib-sha")} need={!!sha.trim() && !/^[0-9a-fA-F]{64}$/.test(sha.trim())} bind:value={sha} hint={t("vm-lib-sha-hint")} />
    {#if downloadError}<p class="vm-error" role="alert">{downloadError}</p>{/if}
  </div>
  {#snippet actions()}
    <Button onclick={() => (downloadOpen = false)}>{t("cancel")}</Button>
    <Button variant="primary" invalid={!validDownload} onclick={download}>{t("vm-lib-download")}</Button>
  {/snippet}
</Dialog>

<Question
  bind:open={removeOpen}
  icon="trash-2"
  title={t("vm-lib-remove-title", { name: removing?.image.name ?? "" })}
  text={t("vm-lib-remove-body")}
  confirm={t("vm-remove")}
  destructive
  onconfirm={remove}
/>

<style>
  .meter { width: 120px; }
  .sha { margin: 0; padding: 0 var(--enz-space-5) var(--enz-space-3) calc(var(--enz-space-5) * 2 + 24px); font-size: var(--enz-text-label); color: var(--enz-text-muted); }
  .sha summary { cursor: pointer; width: fit-content; }
  .sha p { margin: var(--enz-space-2) 0 0; }
  .label { color: var(--enz-text-subtle); }
  @media (max-width: 720px) { .sha { padding-inline-start: var(--enz-space-5); } }
</style>
