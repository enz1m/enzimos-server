<script lang="ts">
  // Chooses PCI devices for a VM, a whole IOMMU group at a time. The root
  // service checks everything again in its plan.
  import type { VmHost } from "../api/generated/VmHost";
  import { t } from "../i18n";
  import { Badge, Icon, SelectField } from "../ui";
  import { builtInGraphics, companions, hostNeeds, pciGroups } from "./groups";

  let { host, vm, selected = $bindable([]), roms = $bindable({}), romFiles }: {
    host: VmHost;
    vm: string;
    selected: string[];
    roms: Record<string, string>;
    romFiles: string[];
  } = $props();
  const groups = $derived(pciGroups(host));

  function toggle(address: string, on: boolean) {
    const set = companions(host, address);
    selected = on ? [...new Set([...selected, ...set])].sort() : selected.filter((a) => !set.includes(a));
    for (const a of set) roms[a] ??= "";
  }
  const blocked = (address: string) =>
    companions(host, address).some((a) => {
      const d = host.pci.find((x) => x.address === a);
      return d ? hostNeeds(d) : false;
    });
</script>

<div class="picker">
  <p class="vm-hint">{t("vm-pci-hint")}</p>
  {#each groups as group (group.id ?? "none")}
    <div class="group">
      <span class="group-title">{group.id === null ? t("vm-pci-no-group") : t("vm-pci-group", { id: group.id })}</span>
      {#each group.devices as d (d.address)}
        {@const off = group.id === null || blocked(d.address)}
        <label class="vm-check" class:disabled={off}>
          <input type="checkbox" disabled={off} checked={selected.includes(d.address)} onchange={(e) => toggle(d.address, e.currentTarget.checked)} />
          <span class="text">
            <span>
              {d.name} <Badge>{t(`pci-kind-${d.kind}`)}</Badge>
              {#if d.physfn} <Badge tone="accent">{t("vm-gpu-vf-badge")}</Badge>{/if}
            </span>
            <span class="vm-hint">
              {d.vendor} · {d.address} · {d.driver || t("pci-no-driver")}
              {#if d.physfn} · {t("vm-gpu-vf-of", { parent: d.physfn })}{/if}
            </span>
            {#if d.hostUse}<span class="warn"><Icon name="triangle-alert" size={14} />{t("pci-host-use", { use: d.hostUse })}</span>{/if}
            {#if d.usedBy.filter((v) => v !== vm).length}<span class="vm-hint">{t("vm-used-by", { vms: d.usedBy.filter((v) => v !== vm).join(", ") })}</span>{/if}
          </span>
        </label>
        {#if selected.includes(d.address) && d.kind === "gpu"}
          <div class="rom">
            <SelectField
              label={t("vm-pci-rom")}
              bind:value={roms[d.address]}
              options={[{ value: "", label: t(builtInGraphics(d) ? "vm-pci-rom-builtin" : "vm-pci-rom-none") }, ...romFiles.map((r) => ({ value: r, label: r }))]}
              hint={t(builtInGraphics(d) ? "vm-pci-rom-builtin-hint" : "vm-pci-rom-hint")}
            />
          </div>
        {/if}
      {/each}
    </div>
  {/each}
</div>

<style>
  .picker { display: flex; flex-direction: column; gap: var(--enz-space-5); max-height: 55vh; overflow: auto; }
  .group { display: flex; flex-direction: column; gap: var(--enz-space-3); padding: var(--enz-space-4); border-radius: var(--enz-shape-row); background: var(--enz-surface-alt); }
  .group-title { font-size: var(--enz-text-footnote); font-weight: var(--enz-weight-semibold); color: var(--enz-text-muted); }
  .text { display: flex; flex-direction: column; gap: var(--enz-space-1); }
  .warn { display: flex; gap: var(--enz-space-2); align-items: center; font-size: var(--enz-text-label); color: var(--enz-tone-warning-fg); }
  .rom { padding-inline-start: var(--enz-space-8); }
</style>
