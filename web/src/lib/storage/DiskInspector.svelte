<script lang="ts">
  import { api, finished, type BurnIn, type SmartDetails } from "../api/client";
  import type { StorageDisk } from "../api/generated/StorageDisk";
  import { describe, describeOperationError } from "../errors";
  import { bytes, relativeTime } from "../format";
  import { t } from "../i18n";
  import { Badge, Button, Icon, Meter, Row, Select, showToast } from "../ui";
  import ChangeDialog from "./ChangeDialog.svelte";
  import { diskTemperature, formatDiskSlot, formatPowerOnHours } from "./pools";
  import { roleLabel, roleNote, transportName } from "./roles";

  let {
    disk,
    burnIn,
    loadSmart = api.smart,
    onchanged,
    onCreatePool,
    onAddToPool,
    addTargetName,
  }: {
    disk: StorageDisk;
    burnIn?: BurnIn;
    loadSmart?: (id: string) => Promise<SmartDetails>;
    onchanged: () => void;
    onCreatePool?: (diskId: string) => void;
    onAddToPool?: (diskId: string) => void;
    addTargetName?: string;
  } = $props();

  let smart = $state<SmartDetails | null>(null);
  let error = $state("");
  let loadSeq = 0;

  $effect(() => {
    const id = disk.disk.id;
    const seq = ++loadSeq;
    smart = null;
    error = "";
    loadSmart(id)
      .then((s) => {
        if (seq === loadSeq) smart = s;
      })
      .catch((e) => {
        if (seq === loadSeq) error = describe(e);
      });
  });

  async function runSelfTest(kind: "short" | "long") {
    try {
      const op = await api.plan("smart-test", { disk: disk.disk.id, kind });
      const result = await finished(await api.submit(op.id, op.planSha256));
      if (result.state === "completed") {
        const minutes = kind === "short" ? smart?.shortMinutes : smart?.longMinutes;
        showToast("success", t(`disk-test-started-${kind}`), minutes ? t("disk-test-minutes", { minutes }) : undefined);
        smart = await loadSmart(disk.disk.id);
      } else {
        showToast("error", describeOperationError(result.error, result.result));
      }
    } catch (e) {
      showToast("error", describe(e));
    }
  }

  const empty = $derived(disk.role.kind === "empty" && !disk.identityShared && !!disk.byId);
  const running = $derived(!!burnIn && !burnIn.finished);
  const erasable = $derived(!["empty", "system", "pool", "inUse"].includes(disk.role.kind) && !disk.identityShared && !!disk.byId);
  let eraseOpen = $state(false);
  let burnOpen = $state(false);
  let stopOpen = $state(false);
  let mode = $state("write");

  const hours = (seconds: number) => Math.max(1, Math.round(seconds / 3600));
  const counters = ["reallocated", "pending", "uncorrectable", "crcErrors", "mediaErrors"] as const;
  const testName = (kind: string) => (/short/i.test(kind) ? t("disk-test-quick") : /extended|long/i.test(kind) ? t("disk-test-full") : kind);
  const temperature = $derived(diskTemperature(disk.disk, smart?.temperature));
  const healthTone = { good: "success", attention: "warning", failing: "error", unknown: "neutral" } as const;
  const role = $derived(roleLabel(disk.role));
  const note = $derived(roleNote(disk.role));
  const bay = $derived(formatDiskSlot(disk.disk));

  function ago(testHours?: number) {
    if (testHours == null || smart?.powerOnHours == null) return "";
    const h = Math.max(0, smart.powerOnHours - testHours);
    return h < 1 ? t("disk-test-just-now") : h < 48 ? t("disk-test-hours-ago", { hours: h }) : t("disk-test-days-ago", { days: Math.round(h / 24) });
  }
</script>

<div class="disk-inspector">
  <div class="insp-head">
    <div class="insp-title-row">
      <h2>{disk.disk.model || disk.disk.name}</h2>
      {#if !(disk.disk.asleep && disk.disk.health === "unknown")}
        <Badge tone={healthTone[disk.disk.health]}>{t(`health-${disk.disk.health}`)}</Badge>
      {/if}
      {#if disk.disk.asleep && !running}
        <Badge>{t("disk-asleep")}</Badge>
      {/if}
      {#if !running}
        <Badge tone={empty ? "accent" : "neutral"}>{role.label}</Badge>
      {/if}
    </div>
    <div class="insp-actions">
      {#if empty && !running && onAddToPool && addTargetName}
        <Button size="md" onclick={() => onAddToPool(disk.disk.id)}>Add to {addTargetName}</Button>
      {/if}
      {#if empty && !running && onCreatePool}
        <Button variant="primary" size="md" icon="plus" onclick={() => onCreatePool(disk.disk.id)}>{t("pools-new")}</Button>
      {/if}
      {#if erasable && !running}
        <Button variant="destructive" size="md" icon="trash-2" onclick={() => (eraseOpen = true)}>{t("disk-erase")}</Button>
      {/if}
    </div>
  </div>

  {#if disk.disk.healthNotes.length && disk.disk.health !== "unknown"}
    <div class="callout" class:danger={disk.disk.health === "failing"}>
      <Icon name="triangle-alert" size={16} />
      <span>{disk.disk.healthNotes.join(" · ")}</span>
    </div>
  {/if}

  <div class="card">
    <div class="facts-grid">
      <div class="fact">
        <span class="fact-label">Device</span>
        <strong class="mono">{disk.disk.name}{bay ? ` · ${bay}` : ""}</strong>
      </div>
      <div class="fact">
        <span class="fact-label">Capacity</span>
        <strong>{bytes(disk.disk.sizeBytes)}</strong>
      </div>
      <div class="fact">
        <span class="fact-label">Interface</span>
        <strong>{transportName(disk.disk.transport) || (disk.disk.rotational ? "HDD" : "SSD")}</strong>
      </div>
      <div class="fact">
        <span class="fact-label">{t("disk-temperature")}</span>
        <strong>{temperature != null ? `${temperature} °C` : "—"}</strong>
      </div>
      <div class="fact">
        <span class="fact-label">{t("disk-hours")}</span>
        <strong>{formatPowerOnHours(smart?.powerOnHours ?? disk.disk.powerOnHours)}</strong>
      </div>
      <div class="fact">
        <span class="fact-label">Serial</span>
        <strong class="mono">{disk.disk.serial || "—"}</strong>
      </div>
    </div>
    {#if note || disk.identityShared}
      <p class="muted">{[note, disk.identityShared ? t("disk-identity-shared") : ""].filter(Boolean).join(" · ")}</p>
    {/if}
  </div>

  {#if empty || burnIn}
    <div class="card">
      <div class="card-head-row">
        <h3>{t("burn-in")}</h3>
        {#if running && burnIn}
          <Button variant="destructive" onclick={() => (stopOpen = true)}>{t("burn-in-stop")}</Button>
        {:else if empty && !running}
          <Button onclick={() => (burnOpen = true)}>{burnIn ? t("burn-in-again") : t("burn-in-start")}</Button>
        {/if}
      </div>
      {#if running && burnIn}
        <p class="muted">{t(`burn-in-phase-${burnIn.phase}`)} · {t("burn-in-started", { when: relativeTime(burnIn.started), mode: t(`burn-in-mode-${burnIn.mode}`) })}</p>
        <div class="meter-row"><Meter label={t("burn-in")} value={burnIn.percent} max={100} /><span>{burnIn.percent}%</span></div>
      {:else if burnIn && burnIn.finished}
        <div class="burn-result">
          <Badge tone={burnIn.result === "passed" ? "success" : burnIn.result === "stopped" || burnIn.result === "incomplete" ? "warning" : "error"}>{t(`burn-in-badge-${burnIn.result ?? "failed"}`)}</Badge>
          <span class="muted">{relativeTime(burnIn.finished)}{burnIn.detail ? ` · ${burnIn.detail}` : ""}</span>
        </div>
        <table>
          <thead><tr><th>{t("burn-in-counter")}</th><th class="num">{t("burn-in-before")}</th><th class="num">{t("burn-in-after")}</th></tr></thead>
          <tbody>
            <tr class:bad={burnIn.badBlocks > 0}><td>{t("burn-in-bad-blocks")}</td><td class="num">–</td><td class="num">{burnIn.badBlocks}</td></tr>
            {#each counters as c (c)}
              {@const after = burnIn.after?.[c]}
              <tr class:bad={after != null && after > burnIn.before[c]}><td>{t(`burn-in-counter-${c}`)}</td><td class="num">{burnIn.before[c]}</td><td class="num">{after ?? "–"}</td></tr>
            {/each}
            <tr><td>{t("burn-in-smart-test")}</td><td class="num">–</td><td class="num">{burnIn.smartTest ? t(`burn-in-smart-${burnIn.smartTest === "passed" || burnIn.smartTest === "unavailable" ? burnIn.smartTest : "failed"}`) : "–"}</td></tr>
          </tbody>
        </table>
      {:else}
        <p class="muted">{t("burn-in-why-hint")}</p>
      {/if}
    </div>
  {/if}

  <div class="card">
    <div class="card-head-row">
      <h3>SMART Diagnostics</h3>
      {#if smart?.available}
        <div class="btn-group">
          <Button icon="scan-search" disabled={!smart.canTest || !!smart.testRemainingPercent} onclick={() => runSelfTest("short")}>{t("disk-test-short")}</Button>
          <Button icon="scan-search" disabled={!smart.canTest || !!smart.testRemainingPercent} onclick={() => runSelfTest("long")}>{t("disk-test-long")}</Button>
        </div>
      {/if}
    </div>

    {#if error}
      <p class="error-text" role="alert">{error}</p>
    {:else if !smart}
      <p class="muted">{t("loading")}</p>
    {:else if !smart.available}
      <p class="muted">{t("disk-smart-none-hint")}</p>
    {:else}
      {#if smart.testRemainingPercent}
        <Row icon="scan-search" title={t("disk-test-running", { remaining: smart.testRemainingPercent })} />
      {/if}
      {#if !smart.canTest}
        <p class="muted">{t("disk-test-unsupported")}</p>
      {/if}

      <div class="sub-block">
        <h4>{t("disk-tests")}</h4>
        {#if smart.tests.length === 0}
          <p class="muted">{t("disk-tests-none")}</p>
        {:else}
          <table>
            <thead><tr><th>{t("disk-test-kind")}</th><th>{t("disk-test-result")}</th><th class="num">{t("disk-test-at")}</th></tr></thead>
            <tbody>
              {#each smart.tests.slice(0, 6) as item, idx (idx)}
                <tr class:bad={!item.passed}><td>{testName(item.kind)}</td><td>{item.passed ? t("disk-test-passed") : item.result}</td><td class="num">{ago(item.hours)}</td></tr>
              {/each}
            </tbody>
          </table>
        {/if}
      </div>

      {#if smart.attributes.length}
        <details class="attr-details">
          <summary>{t("disk-attributes", { count: smart.attributes.length })}</summary>
          <div class="table-wrap">
            <table>
              <thead><tr><th>ID</th><th>{t("disk-attribute")}</th><th class="num">{t("disk-attribute-value")}</th><th class="num">{t("disk-attribute-worst")}</th><th class="num">{t("disk-attribute-threshold")}</th><th>{t("disk-attribute-raw")}</th></tr></thead>
              <tbody>
                {#each smart.attributes as a, idx (idx)}
                  <tr class:bad={a.failing}><td>{a.id ?? ""}</td><td>{a.name}</td><td class="num">{a.value ?? ""}</td><td class="num">{a.worst ?? ""}</td><td class="num">{a.threshold ?? ""}</td><td class="mono">{a.raw}</td></tr>
                {/each}
              </tbody>
            </table>
          </div>
        </details>
      {/if}
    {/if}
  </div>
</div>

<ChangeDialog
  bind:open={burnOpen}
  title={t("burn-in-title", { model: disk.disk.model || disk.disk.name })}
  confirm={mode === "write" ? t("burn-in-confirm-write") : t("burn-in-confirm-read")}
  destructive={mode === "write"}
  done={t("burn-in-started-toast")}
  request={() => ({ operation: "disk-burn-in", params: { disk: disk.disk.id, mode } })}
  ondone={onchanged}
>
  {#snippet form()}
    <div class="form">
      <p class="muted">{t("burn-in-explain")}</p>
      <div class="line"><span>{t("burn-in-mode")}</span><Select label={t("burn-in-mode")} bind:value={mode} options={[{ value: "write", label: t("burn-in-mode-write") }, { value: "read", label: t("burn-in-mode-read") }]} /></div>
      <p class="muted">{t(`burn-in-mode-${mode}-hint`, { hours: hours(Number(disk.disk.sizeBytes) / (150 * 1024 * 1024) * (mode === "write" ? 8 : 1)) })}</p>
    </div>
  {/snippet}
</ChangeDialog>

<ChangeDialog
  bind:open={eraseOpen}
  title={t("disk-erase-title", { disk: disk.disk.model || disk.disk.name })}
  confirm={t("disk-erase-confirm")}
  destructive
  done={t("disk-erase-done", { disk: disk.disk.model || disk.disk.name })}
  request={() => ({ operation: "disk-erase", params: { disk: disk.disk.id } })}
  ondone={onchanged}
/>

<ChangeDialog
  icon="hard-drive"
  bind:open={stopOpen}
  title={t("burn-in-stop-title")}
  confirm={t("burn-in-stop")}
  destructive
  done={t("burn-in-stopped-toast")}
  request={() => ({ operation: "disk-burn-in-stop", params: { disk: disk.disk.id } })}
  ondone={onchanged}
/>

<style>
  .disk-inspector { display: flex; flex-direction: column; gap: var(--enz-space-7); min-width: 0; }
  .insp-head { display: flex; align-items: center; justify-content: space-between; gap: var(--enz-space-5); flex-wrap: wrap; }
  .insp-title-row { display: flex; align-items: center; gap: var(--enz-space-3); flex-wrap: wrap; min-width: 0; }
  .insp-title-row h2 { margin: 0; font-size: var(--enz-text-large-title); font-weight: var(--enz-weight-extrabold); letter-spacing: -0.02em; }
  .insp-actions { display: flex; align-items: center; gap: var(--enz-space-3); flex-wrap: wrap; }

  .callout {
    display: flex; align-items: center; gap: var(--enz-space-4);
    padding: var(--enz-space-5) var(--enz-space-6);
    border-radius: var(--enz-radius-lg);
    background: var(--enz-warning-soft);
    color: var(--enz-tone-warning-fg);
    font-size: var(--enz-text-footnote);
  }
  .callout.danger { background: var(--enz-danger-soft); color: var(--enz-tone-error-fg); }

  .card {
    background: var(--enz-surface);
    border: 1px solid var(--enz-border);
    border-radius: 14px;
    padding: var(--enz-space-7) var(--enz-space-8);
    display: flex; flex-direction: column; gap: var(--enz-space-5);
  }
  .card-head-row { display: flex; align-items: center; justify-content: space-between; gap: var(--enz-space-4); flex-wrap: wrap; }
  .card h3 { margin: 0; font-size: 14px; font-weight: var(--enz-weight-bold); }
  .card h4 { margin: 0 0 var(--enz-space-3); font-size: var(--enz-text-label); font-weight: var(--enz-weight-semibold); color: var(--enz-text-muted); text-transform: uppercase; letter-spacing: 0.03em; }
  .btn-group { display: flex; align-items: center; gap: var(--enz-space-3); flex-wrap: wrap; }

  .facts-grid { display: grid; grid-template-columns: repeat(3, minmax(0, 1fr)); gap: var(--enz-space-4); }
  .fact {
    display: flex; flex-direction: column; gap: 3px;
    padding: var(--enz-space-4) var(--enz-space-5);
    border-radius: var(--enz-radius-lg);
    background: var(--enz-background);
    border: 1px solid color-mix(in srgb, var(--enz-border) 70%, transparent);
    min-width: 0;
  }
  .fact-label { font-size: var(--enz-text-label); color: var(--enz-text-muted); }
  .fact strong { font-size: var(--enz-text-body); font-weight: var(--enz-weight-semibold); overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  .mono { font-family: var(--enz-font-mono); font-size: 12.5px; }

  .burn-result { display: flex; align-items: center; gap: var(--enz-space-4); flex-wrap: wrap; }
  .meter-row { display: flex; align-items: center; gap: var(--enz-space-4); font-variant-numeric: tabular-nums; font-size: var(--enz-text-footnote); }
  .meter-row :global(:first-child) { flex: 1; }
  .muted { margin: 0; font-size: var(--enz-text-footnote); color: var(--enz-text-muted); line-height: 1.45; }
  .error-text { margin: 0; font-size: var(--enz-text-footnote); color: var(--enz-error); }

  .sub-block { display: flex; flex-direction: column; }
  .table-wrap { overflow-x: auto; }
  table { width: 100%; border-collapse: collapse; font-size: var(--enz-text-label); }
  th, td { padding: var(--enz-space-3) var(--enz-space-4); text-align: start; border-bottom: var(--enz-stroke-hairline) solid var(--enz-border); }
  th { color: var(--enz-text-muted); font-weight: var(--enz-weight-medium); }
  tbody tr:last-child td { border-bottom: 0; }
  .num { text-align: end; font-variant-numeric: tabular-nums; }
  tr.bad td { color: var(--enz-tone-error-fg); font-weight: var(--enz-weight-semibold); }
  .attr-details summary { cursor: pointer; color: var(--enz-text-muted); font-size: var(--enz-text-label); font-weight: var(--enz-weight-medium); margin-bottom: var(--enz-space-3); }
  .form { display: flex; flex-direction: column; gap: var(--enz-space-5); color: var(--enz-text); }
  .line { display: flex; align-items: center; justify-content: space-between; gap: var(--enz-space-6); }

  @media (max-width: 640px) {
    .facts-grid { grid-template-columns: repeat(2, minmax(0, 1fr)); }
    .card { padding: var(--enz-space-6); }
  }
</style>
