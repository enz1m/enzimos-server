<script lang="ts">
  // One disk: its SMART attributes and self-tests, running a test now, for
  // an empty disk a burn-in before it holds anything, and for a disk with
  // old data erasing it.
  import { api, finished, type BurnIn, type SmartDetails } from "../api/client";
  import type { StorageDisk } from "../api/generated/StorageDisk";
  import { describe, describeOperationError } from "../errors";
  import { bytes, relativeTime } from "../format";
  import { t } from "../i18n";
  import { Badge, Button, Dialog, Meter, Row, Select, showToast } from "../ui";
  import ChangeDialog from "./ChangeDialog.svelte";
  import { transportName } from "./roles";

  let {
    open = $bindable(false),
    disk,
    burnIn,
    loadSmart = api.smart,
    onchanged,
  }: {
    open?: boolean;
    disk: StorageDisk;
    burnIn?: BurnIn;
    loadSmart?: (id: string) => Promise<SmartDetails>;
    onchanged: () => void;
  } = $props();

  let smart = $state<SmartDetails | null>(null);
  let error = $state("");
  $effect(() => {
    if (open) {
      smart = null;
      error = "";
      loadSmart(disk.disk.id).then((s) => (smart = s)).catch((e) => (error = describe(e)));
    }
  });
  async function test(kind: "short" | "long") {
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
  // A disk with old data that nothing uses and that has an identity of its
  // own; the root service checks again when it runs.
  const erasable = $derived(!["empty", "system", "pool", "inUse"].includes(disk.role.kind) && !disk.identityShared && !!disk.byId);
  let eraseOpen = $state(false);
  let burnOpen = $state(false);
  let stopOpen = $state(false);
  let mode = $state("write");
  const hours = (seconds: number) => Math.max(1, Math.round(seconds / 3600));
  const counters = ["reallocated", "pending", "uncorrectable", "crcErrors", "mediaErrors"] as const;
  const testName = (kind: string) => (/short/i.test(kind) ? t("disk-test-quick") : /extended|long/i.test(kind) ? t("disk-test-full") : kind);
  // Tests are logged at the disk's power-on hours.
  function ago(hours?: number) {
    if (hours == null || smart?.powerOnHours == null) return "";
    const h = Math.max(0, smart.powerOnHours - hours);
    return h < 1 ? t("disk-test-just-now") : h < 48 ? t("disk-test-hours-ago", { hours: h }) : t("disk-test-days-ago", { days: Math.round(h / 24) });
  }
</script>

<Dialog bind:open title={disk.disk.model || disk.disk.name} wide>
  <div class="body">
    <p class="meta">{[disk.disk.name, bytes(disk.disk.sizeBytes), transportName(disk.disk.transport), disk.disk.serial].filter(Boolean).join(" · ")}</p>
    {#if empty || burnIn}
      <h3>{t("burn-in")}</h3>
      {#if running && burnIn}
        <Row icon="refresh-cw" title={t(`burn-in-phase-${burnIn.phase}`)} subtitle={t("burn-in-started", { when: relativeTime(burnIn.started), mode: t(`burn-in-mode-${burnIn.mode}`) })}>
          {#snippet trailing()}<Button variant="destructive" onclick={() => (stopOpen = true)}>{t("burn-in-stop")}</Button>{/snippet}
        </Row>
        <div class="meter"><Meter label={t("burn-in")} value={burnIn.percent} max={100} /><span>{burnIn.percent}%</span></div>
      {:else if burnIn && burnIn.finished}
        <Row icon={burnIn.result === "passed" ? "circle-check" : "triangle-alert"} title={t(`burn-in-result-${burnIn.result ?? "failed"}`)} subtitle={`${relativeTime(burnIn.finished)} · ${burnIn.detail}`}>
          {#snippet trailing()}<Badge tone={burnIn.result === "passed" ? "success" : burnIn.result === "stopped" || burnIn.result === "incomplete" ? "warning" : "error"}>{t(`burn-in-badge-${burnIn.result ?? "failed"}`)}</Badge>{/snippet}
        </Row>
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
      {/if}
      {#if empty && !running}
        <Row icon="hard-drive" title={t("burn-in-why")} subtitle={t("burn-in-why-hint")}>
          {#snippet trailing()}<Button onclick={() => (burnOpen = true)}>{burnIn ? t("burn-in-again") : t("burn-in-start")}</Button>{/snippet}
        </Row>
      {/if}
    {/if}
    {#if erasable && !running}
      <Row icon="trash-2" title={t("disk-erase-why")} subtitle={t("disk-erase-hint")}>
        {#snippet trailing()}<Button variant="destructive" onclick={() => (eraseOpen = true)}>{t("disk-erase")}</Button>{/snippet}
      </Row>
    {/if}
    {#if error}
      <p class="error" role="alert">{error}</p>
    {:else if !smart}
      <p class="meta">{t("loading")}</p>
    {:else if !smart.available}
      <Row icon="info" title={t("disk-smart-none")} subtitle={t("disk-smart-none-hint")} />
    {:else}
      <div class="facts">
        <div><span>{t("disk-temperature")}</span><strong>{smart.temperature != null ? `${smart.temperature} °C` : "–"}</strong></div>
        <div><span>{t("disk-hours")}</span><strong>{smart.powerOnHours != null ? t("disk-years", { years: (smart.powerOnHours / 8766).toFixed(1) }) : "–"}</strong>{#if smart.powerOnHours != null}<small>{t("disk-hours-value", { hours: smart.powerOnHours })}</small>{/if}</div>
        <div><span>{t("disk-health")}</span><strong>{t(`health-${disk.disk.health}`)}</strong></div>
      </div>
      {#if smart.testRemainingPercent}
        <Row icon="scan-search" title={t("disk-test-running", { remaining: smart.testRemainingPercent })} />
      {/if}
      <div class="buttons">
        <Button icon="scan-search" disabled={!smart.canTest || !!smart.testRemainingPercent} onclick={() => test("short")}>{t("disk-test-short")}</Button>
        <Button icon="scan-search" disabled={!smart.canTest || !!smart.testRemainingPercent} onclick={() => test("long")}>{t("disk-test-long")}</Button>
        {#if !smart.canTest}<span class="meta">{t("disk-test-unsupported")}</span>{/if}
      </div>
      <h3>{t("disk-tests")}</h3>
      {#if smart.tests.length === 0}
        <p class="meta">{t("disk-tests-none")}</p>
      {:else}
        <table>
          <thead><tr><th>{t("disk-test-kind")}</th><th>{t("disk-test-result")}</th><th class="num">{t("disk-test-at")}</th></tr></thead>
          <tbody>
            {#each smart.tests.slice(0, 6) as test, i (i)}
              <tr class:bad={!test.passed}><td>{testName(test.kind)}</td><td>{test.passed ? t("disk-test-passed") : test.result}</td><td class="num">{ago(test.hours)}</td></tr>
            {/each}
          </tbody>
        </table>
      {/if}
      <details>
        <summary>{t("disk-attributes", { count: smart.attributes.length })}</summary>
        <table>
          <thead><tr><th>ID</th><th>{t("disk-attribute")}</th><th class="num">{t("disk-attribute-value")}</th><th class="num">{t("disk-attribute-worst")}</th><th class="num">{t("disk-attribute-threshold")}</th><th>{t("disk-attribute-raw")}</th></tr></thead>
          <tbody>
            {#each smart.attributes as a, i (i)}
              <tr class:bad={a.failing}><td>{a.id ?? ""}</td><td>{a.name}</td><td class="num">{a.value ?? ""}</td><td class="num">{a.worst ?? ""}</td><td class="num">{a.threshold ?? ""}</td><td>{a.raw}</td></tr>
            {/each}
          </tbody>
        </table>
      </details>
    {/if}

  </div>
  {#snippet actions()}<Button autofocus onclick={() => (open = false)}>{t("close")}</Button>{/snippet}
</Dialog>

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
      <p class="meta">{t("burn-in-explain")}</p>
      <div class="line"><span>{t("burn-in-mode")}</span><Select label={t("burn-in-mode")} bind:value={mode} options={[{ value: "write", label: t("burn-in-mode-write") }, { value: "read", label: t("burn-in-mode-read") }]} /></div>
      <p class="meta">{t(`burn-in-mode-${mode}-hint`, { hours: hours(Number(disk.disk.sizeBytes) / (150 * 1024 * 1024) * (mode === "write" ? 8 : 1)) })}</p>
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
  ondone={() => {
    open = false;
    onchanged();
  }}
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
  .body { display: flex; flex-direction: column; gap: var(--enz-space-5); color: var(--enz-text); }
  .body :global(.row) { padding-inline: 0; }
  .meta { margin: 0; color: var(--enz-text-muted); font-size: var(--enz-text-label); }
  .error { margin: 0; color: var(--enz-error); }
  .facts { display: grid; grid-template-columns: repeat(3, 1fr); gap: var(--enz-space-5); }
  .facts div { display: flex; flex-direction: column; gap: var(--enz-space-1); padding: var(--enz-space-4) var(--enz-space-5); border-radius: var(--enz-shape-row); background: var(--enz-surface-alt); }
  .facts span { font-size: var(--enz-text-footnote); color: var(--enz-text-muted); }
  .buttons { display: flex; flex-wrap: wrap; align-items: center; gap: var(--enz-space-3); }
  h3 { margin: var(--enz-space-3) 0 0; font-size: var(--enz-text-footnote); font-weight: var(--enz-weight-semibold); color: var(--enz-text-muted); }
  table { width: 100%; border-collapse: collapse; font-size: var(--enz-text-label); }
  th, td { padding: var(--enz-space-2) var(--enz-space-3); text-align: start; border-bottom: var(--enz-stroke-hairline) solid var(--enz-border); }
  th { color: var(--enz-text-muted); font-weight: var(--enz-weight-medium); }
  .num { text-align: end; font-variant-numeric: tabular-nums; }
  tr.bad td { color: var(--enz-tone-error-fg); font-weight: var(--enz-weight-semibold); }
  details summary { cursor: pointer; color: var(--enz-text-muted); font-size: var(--enz-text-label); margin-bottom: var(--enz-space-3); }
  .meter { display: flex; align-items: center; gap: var(--enz-space-4); padding: 0 0 var(--enz-space-2); font-variant-numeric: tabular-nums; }
  .meter :global(:first-child) { flex: 1; }
  .facts small { color: var(--enz-text-muted); font-size: var(--enz-text-footnote); }
  .form { display: flex; flex-direction: column; gap: var(--enz-space-5); color: var(--enz-text); }
  .line { display: flex; align-items: center; justify-content: space-between; gap: var(--enz-space-6); }
</style>
