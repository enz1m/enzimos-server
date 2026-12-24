<script lang="ts">
  // The UPS the server runs on when the power fails, what the power button
  // does, and when idle spinning disks spin down.
  import { onMount } from "svelte";
  import { api, finished, type PowerDisk, type PowerOverview, type UpsOverview } from "../api/client";
  import { bytes } from "../format";
  import type { DeviceList } from "../api/generated/DeviceList";
  import { describe, describeOperationError } from "../errors";
  import { t } from "../i18n";
  import { Badge, Button, Icon, Row, Section, Select, showToast } from "../ui";
  import Hardware from "./Hardware.svelte";
  import UpsDialog from "./UpsDialog.svelte";
  import { pollVisible } from "../poll";
  import { driveName, driveTag } from "../storage/drives";

  let {
    loadUps = api.ups,
    loadPower = api.powerSettings,
    loadDevices = api.devices,
    saveUps = api.setUps,
    server = "",
    preview = false,
    drives = false,
    showUps = true,
    onPowerLoaded,
  }: {
    loadUps?: () => Promise<UpsOverview>;
    loadPower?: () => Promise<PowerOverview>;
    loadDevices?: () => Promise<DeviceList>;
    saveUps?: typeof api.setUps;
    server?: string;
    /** Opens the UPS dialog at once (demo). */
    preview?: boolean;
    /** Shows the per-drive list at once (demo). */
    drives?: boolean;
    /** Shows the UPS row and dialog inside this section. */
    showUps?: boolean;
    onPowerLoaded?: (power: PowerOverview) => void;
  } = $props();

  let ups = $state<UpsOverview | null>(null);
  let power = $state<PowerOverview | null>(null);
  let error = $state("");
  // svelte-ignore state_referenced_locally
  let upsOpen = $state(preview);
  let saved = $state("");
  let busy = $state(false);

  async function refreshUps() {
    try {
      ups = await loadUps();
    } catch (e) {
      error = describe(e);
    }
  }
  onMount(async () => {
    if (showUps) refreshUps();
    try {
      power = await loadPower();
      saved = JSON.stringify(power.settings);
      onPowerLoaded?.(power);
    } catch (e) {
      error = describe(e);
    }
  });
  // The UPS's state follows the server's own checks.
  $effect(() => {
    if (!showUps) return;
    return pollVisible(refreshUps, 10_000);
  });

  const minutesLabel = (m: number) => (m === 0 ? t("power-spin-never") : m < 60 ? t("power-minutes", { n: m }) : t("power-hours", { n: m / 60 }));
  const minuteOptions = $derived((power?.minutes ?? []).map((m) => ({ value: String(m), label: minutesLabel(m) })));
  const changed = $derived(power !== null && JSON.stringify(power.settings) !== saved);

  function upsSubtitle(o: UpsOverview): string {
    if (o.settings.mode === "off") return t("power-ups-off-hint");
    const s = o.status;
    if (!s || s.state === "unreachable") return t("power-ups-unreachable");
    const parts = [t(`power-ups-state-${s.state}`)];
    if (s.charge != null) parts.push(t("power-ups-charge", { n: Math.round(s.charge) }));
    if (s.runtimeSeconds != null) parts.push(t("power-ups-runtime", { n: Math.round(s.runtimeSeconds / 60) }));
    if (s.model) parts.push(s.model);
    return parts.join(" · ");
  }
  const upsTone = (o: UpsOverview) =>
    o.shuttingDown || o.status?.state === "low" ? "error" : o.status?.state === "battery" || o.status?.state === "unreachable" || o.status?.replaceBattery ? "warning" : "success";
  const upsBadge = (o: UpsOverview) =>
    o.shuttingDown ? t("power-ups-shutting-down") : o.status?.replaceBattery ? t("power-ups-replace") : t(`power-ups-badge-${o.status?.state ?? "unknown"}`);

  // Only states that need the owner's attention get a badge.
  const needsAttention = (o: UpsOverview) => o.settings.mode !== "off" && (!!o.shuttingDown || !!o.status?.replaceBattery || o.status?.state !== "mains");
  // svelte-ignore state_referenced_locally
  let perDrive = $state(drives);
  const own = $derived(power ? Object.keys(power.settings.disks).length : 0);
  const resting = $derived(power ? power.disks.filter((d) => d.asleep).length : 0);
  const driveTitle = (d: PowerDisk) => driveName({ ...d, rotational: true }, t);
  const driveLine = (d: PowerDisk) => [bytes(d.sizeBytes), driveTag(d, power?.disks ?? [], t), d.pool ? t("power-disk-pool", { pool: d.pool }) : ""].filter(Boolean).join(" · ");

  function setDisk(id: string, value: string) {
    if (!power) return;
    const disks = { ...power.settings.disks };
    if (value === "default") delete disks[id];
    else disks[id] = Number(value);
    power.settings = { ...power.settings, disks };
  }

  async function save() {
    if (!power) return;
    const next = power.settings;
    busy = true;
    try {
      const op = await api.plan("power-settings-set", { ...next });
      const result = await finished(await api.submit(op.id, op.planSha256));
      if (result.state === "completed") {
        saved = JSON.stringify(next);
        showToast("success", t("power-saved"));
        power = await loadPower();
      } else {
        showToast("error", describeOperationError(result.error, result.result));
      }
    } catch (e) {
      showToast("error", t("power-not-saved"), describe(e));
    } finally {
      busy = false;
    }
  }
</script>

<Section title={t("power-title")}>
  {#if error}
    <Row icon="triangle-alert" title={t("power-unavailable")} subtitle={error} />
  {/if}
  {#if showUps && ups}
    <Row icon="battery-charging" title={t("power-ups")} subtitle={upsSubtitle(ups)}>
      {#snippet trailing()}
        {#if needsAttention(ups!)}<Badge tone={upsTone(ups!)}>{upsBadge(ups!)}</Badge>{/if}
        <Button onclick={() => (upsOpen = true)}>{ups!.settings.mode === "off" ? t("power-ups-set-up") : t("power-ups-change")}</Button>
      {/snippet}
    </Row>
  {/if}
  {#if power}
    <Row icon="power" title={t("power-button")} subtitle={t("power-button-hint")}>
      {#snippet trailing()}
        <Select label={t("power-button")} bind:value={power!.settings.button} options={power!.buttons.map((b) => ({ value: b, label: t(`power-button-${b}`) }))} />
      {/snippet}
    </Row>
    <Row icon="hard-drive" title={t("power-spin-down")} subtitle={power.disks.length ? t("power-spin-down-hint") : t("power-spin-down-none")}>
      {#snippet trailing()}
        <Select
          label={t("power-spin-down")}
          value={String(power!.settings.spinDownMinutes)}
          options={minuteOptions}
          onchange={(v: string) => (power!.settings = { ...power!.settings, spinDownMinutes: Number(v) })}
        />
      {/snippet}
    </Row>
    {#if power.disks.length}
      <div class="drives">
        <button type="button" class="toggle" aria-expanded={perDrive} onclick={() => (perDrive = !perDrive)}>
          <Icon name={perDrive ? "chevron-down" : "chevron-right"} size={14} />
          {t("power-drives", { n: power.disks.length })}{#if own > 0}<span class="muted"> · {t("power-drives-own", { n: own })}</span>{/if}{#if resting > 0}<span class="muted"> · {t("power-drives-resting", { n: resting })}</span>{/if}
        </button>
        {#if perDrive}
          {#each power.disks as disk (disk.id)}
            <Row title={driveTitle(disk)} subtitle={disk.refused ? t("power-disk-refused") : driveLine(disk)}>
              {#snippet trailing()}
                {#if disk.asleep}<Badge tone="neutral">{t("power-disk-asleep")}</Badge>{/if}
                <Select
                  label={t("power-disk-spin-down", { disk: driveTitle(disk) })}
                  value={disk.id in power!.settings.disks ? String(power!.settings.disks[disk.id]) : "default"}
                  options={[{ value: "default", label: t("power-disk-default", { time: minutesLabel(power!.settings.spinDownMinutes) }) }, ...minuteOptions]}
                  onchange={(v: string) => setDisk(disk.id, v)}
                />
              {/snippet}
            </Row>
          {/each}
        {/if}
      </div>
    {/if}
    {#if changed}
      <div class="save"><Button variant="primary" disabled={busy} onclick={save}>{t("power-save")}</Button></div>
    {/if}
  {/if}
</Section>

<div class="next"><Hardware /></div>

{#if showUps && ups}
  <UpsDialog bind:open={upsOpen} overview={ups} {loadDevices} save={saveUps} {server} onsaved={refreshUps} />
{/if}

<style>
  .next { margin-top: var(--enz-space-8); }
  .drives { display: flex; flex-direction: column; margin-left: 44px; }
  .toggle { display: inline-flex; align-items: center; gap: var(--enz-space-2); align-self: flex-start; margin: 0 0 var(--enz-space-2); padding: var(--enz-space-2) var(--enz-space-3); border: 0; border-radius: var(--enz-shape-row); background: none; color: var(--enz-text); font: inherit; font-size: var(--enz-text-label); cursor: pointer; }
  .toggle:hover { background: var(--enz-surface-hover); }
  .muted { color: var(--enz-text-muted); }
  .save { display: flex; justify-content: flex-end; padding: var(--enz-space-2) var(--enz-space-5) var(--enz-space-3); }
</style>
