<script lang="ts">
  import WorkloadHomes, {type Home} from "../../lib/storage/WorkloadHomes.svelte";
  let homes = $state<Home[]>([]);
  // Virtual machines: the list, one VM, a new VM, and the ISO library.
  import { onMount, untrack } from "svelte";
  import type { IsoLibrary } from "../../lib/api/generated/IsoLibrary";
  import type { VmHost } from "../../lib/api/generated/VmHost";
  import type { VmsOverview } from "../../lib/api/generated/VmsOverview";
  import { describe } from "../../lib/errors";
  import { binaryBytes } from "../../lib/format";
  import { t } from "../../lib/i18n";
  import { Badge, Button, Icon, Meter, PageHeader, Row, Section, Segmented } from "../../lib/ui";
  import { sizeLabel, stateLabel, stateTone } from "../../lib/vms/labels";
  import PowerButtons from "../../lib/vms/PowerButtons.svelte";
  import { source } from "../../lib/vms/source";
  import "../../lib/vms/vms.css";
  import ChangeDialog from "../../lib/storage/ChangeDialog.svelte";
  import CreateVm from "./CreateVm.svelte";
  import Library from "./Library.svelte";
  import VmDetail from "./VmDetail.svelte";

  let { open, screen, onnavigate }: {
    /** A VM to open at once (`vm:NAME` pages). */
    open?: string;
    /** `create`, `library` or a VM tab, for screenshots. */
    screen?: string;
    onnavigate?: (page: string) => void;
  } = $props();

  type View = { kind: "list" } | { kind: "vm"; name: string; tab?: string } | { kind: "create"; preview?: number };
  const initial = untrack(() => ({ open, screen }));
  let view = $state<View>(
    initial.screen === "create" ? { kind: "create" } : initial.screen?.startsWith("create-") ? { kind: "create", preview: Number(initial.screen.slice(7)) } : initial.open ? { kind: "vm", name: initial.open, tab: initial.screen } : { kind: "list" },
  );
  let section = $state(initial.screen === "library" ? "library" : "machines");
  let overview = $state<VmsOverview | null>(null);
  let host = $state<VmHost | null>(null);
  let library = $state<IsoLibrary | null>(null);
  let error = $state("");

  async function refresh() {
    try {
      [overview, host, library] = await Promise.all([source.overview(), source.host(), source.library()]);
      error = "";
    } catch (e) {
      error = describe(e);
    }
  }
  async function refreshLibrary() {
    try {
      library = await source.library();
    } catch {
      // The next refresh tries again.
    }
  }
  onMount(() => {
    refresh();
    // The sidebar shows VMs as selected while one is open.
    if (initial.open) onnavigate?.("vms");
    const timer = setInterval(() => {
      if (document.visibilityState === "visible" && view.kind === "list") source.overview().then((o) => (overview = o)).catch(() => {});
    }, 5000);
    return () => clearInterval(timer);
  });

  const vms = $derived(overview?.vms.filter((v) => !v.template) ?? []);
  const templates = $derived(overview?.vms.filter((v) => v.template) ?? []);
  const running = $derived(vms.filter((v) => v.state === "running").length);
  const libraryLine = $derived(
    library?.dataset ? t("vms-library-line", { count: library.images.length, free: binaryBytes(library.freeBytes) }) : t("vm-lib-setup-hint"),
  );
  const activeJobs = $derived(overview?.jobs.filter((j) => j.state === "running" || j.state === "queued") ?? []);
  let importPool = $state("");
  let importOpen = $state(false);
</script>

{#if error && !overview}
  <PageHeader title={t("vms-title")} />
  <Section><Row icon="triangle-alert" title={t("vms-unavailable")} subtitle={error} /></Section>
{:else if !overview || !host}
  <PageHeader title={t("vms-title")} />
  <p class="loading">{t("loading")}</p>
{:else if view.kind === "vm"}
  {#key view.name}
    <VmDetail
      name={view.name}
      tab={view.tab}
      {host}
      {library}
      jobs={overview.jobs}
      onback={() => { view = { kind: "list" }; refresh(); }}
      onopen={(name) => (view = { kind: "vm", name })}
      onchanged={refresh}
    />
  {/key}
{:else if view.kind === "create"}
  <CreateVm
    {homes}
    {host}
    {library}
    taken={overview.vms.map((v) => v.name)}
    preview={view.preview}
    onback={() => (view = { kind: "list" })}
    oncreated={(name) => { refresh(); view = { kind: "vm", name }; }}
    onlibrary={() => { view = { kind: "list" }; section = "library"; }}
  />
{:else}
  <PageHeader title={t("vms-title")} description={section === "library" ? libraryLine : t("vms-description", { running, count: vms.length })}>
    {#snippet actions()}
      <Segmented label={t("vms-title")} bind:value={section} options={[{ value: "machines", label: t("vms-machines") }, { value: "library", label: t("vms-library") }]} />
      {#if section === "machines"}<Button variant="primary" size="lg" icon="plus" disabled={!overview?.kvm || (!host?.pools.length && !!homes.length)} onclick={() => (view = { kind: "create" })}>{t("vms-new")}</Button>{/if}
    {/snippet}
  </PageHeader>

  <WorkloadHomes onchange={(next) => { homes = next; refresh(); }} />
  {#if !overview.kvm}
    <p class="vm-note warning"><Icon name="triangle-alert" size={16} /><span><strong>{t("vms-no-kvm")}</strong><br />{overview.kvmProblem}</span></p>
  {/if}
  {#each overview.foreign as found (found.pool)}
    <Section>
      <Row icon="hard-drive-download" title={t("vms-foreign-title", { pool: found.pool, count: found.vms.length })} subtitle={t("vms-foreign-hint", { vms: found.vms.join(", ") || "—", reason: found.reason })}>
        {#snippet aside()}<Button onclick={() => { importPool = found.pool; importOpen = true; }}>{t("vms-foreign-import")}</Button>{/snippet}
      </Row>
    </Section>
  {/each}

  {#if section === "library"}
    <Library {library} pools={host.pools} onchanged={refreshLibrary} />
  {:else}
    {#if activeJobs.length}
      <Section title={t("vms-jobs")}>
        {#each activeJobs as job (job.id)}
          <Row icon="refresh-cw" title={t(`vm-job-${job.kind}`, { vm: job.vm })} subtitle={job.detail}>
            {#snippet trailing()}<span class="meter"><Meter label={t(`vm-job-${job.kind}`, { vm: job.vm })} value={job.permille} max={1000} /></span>{/snippet}
          </Row>
        {/each}
      </Section>
    {/if}
    <Section title={t("vms-machines-heading")}>
      {#if vms.length === 0}
        <Row icon="monitor" title={t("vms-none")} subtitle={host.pools.length ? t("vms-none-hint") : homes.length ? t("workload-paused") : t("vms-need-pool")} />
      {/if}
      {#each vms as vm (vm.name)}
        <Row
          icon={vm.template ? "layers" : "monitor"}
          title={vm.name}
          subtitle={[t(`vm-os-${vm.os}`), sizeLabel(vm.vcpus, vm.memoryBytes), binaryBytes(vm.diskBytes), vm.addresses[0] ?? ""].filter(Boolean).join(" · ")}
          detail={vm.description || undefined}
          onclick={() => (view = { kind: "vm", name: vm.name })}
        >
          {#snippet trailing()}
            <span class="extra">
              {#if vm.autostart.enabled}<Badge>{t("vms-autostart-badge")}</Badge>{/if}
              {#each vm.passthrough.slice(0, 2) as dev (dev)}<Badge tone="accent">{dev}</Badge>{/each}
            </span>
            <Badge tone={stateTone[vm.state]}>{stateLabel(vm.state)}</Badge>
          {/snippet}
          {#snippet aside()}<PowerButtons compact name={vm.name} status={vm.state} ondone={refresh} />{/snippet}
        </Row>
      {/each}
    </Section>
    {#if templates.length}
      <Section title={t("vms-templates")} description={t("vms-templates-hint")}>
        {#each templates as vm (vm.name)}
          <Row icon="layers" title={vm.name} subtitle={[t(`vm-os-${vm.os}`), sizeLabel(vm.vcpus, vm.memoryBytes), binaryBytes(vm.diskBytes)].join(" · ")} onclick={() => (view = { kind: "vm", name: vm.name })} />
        {/each}
      </Section>
    {/if}
  {/if}
{/if}

<style>
  .loading { color: var(--enz-text-muted); }
  .meter { width: 120px; }
  .extra { display: contents; }
  /* On a phone only the state and the power button stay beside the name. */
  @media (max-width: 600px) { .extra { display: none; } }
</style>

<ChangeDialog
  bind:open={importOpen}
  title={t("vms-foreign-import-title", { pool: importPool })}
  confirm={t("vms-foreign-import")}
  done={t("vms-foreign-imported")}
  request={() => ({ operation: "vm-import", params: { pool: importPool } })}
  ondone={() => refresh()}
/>
