<script lang="ts">
  import type { FactoryResetPreview, UpsOverview } from "../api/client";
  import type { BootSecurity } from "../api/generated/BootSecurity";
  import type { Pool } from "../api/generated/Pool";
  import type { SystemStats } from "../api/generated/SystemStats";
  import type { UpdateStatus } from "../api/generated/UpdateStatus";
  import type { VmHost } from "../api/generated/VmHost";
  import { describeOperationError } from "../errors";
  import { binaryBytes, bytes, relativeTime } from "../format";
  import { dateLocale, t } from "../i18n";
  import { Badge, Button, Icon, TextField } from "../ui";
  import {
    canConfirmFactoryReset,
    canStartUpsSelfTest,
    formatPoolSafetySummary,
    formatUptimeShort,
    failedToStart,
    isUpdateAvailable,
  } from "./settings";

  let {
    server,
    updates,
    ups,
    boot,
    stats,
    host,
    pools = [],
    smartPools = [],
    diskCount = 0,
    lastConfigBackupAt = null,
    resetArmed = false,
    resetPreview = null,
    resetApplied = false,
    resetBusy = false,
    resetError = "",
    upsTestBusy = false,
    scheduleBusy = false,
    overnightTime = "03:30",
    onInstallUpdate,
    onScheduleUpdateOnce,
    onCancelScheduledUpdate,
    onShowUpdateNotes,
    onUpdatePolicy,
    onCheckUpdates,
    onTestUps,
    onConfigureUps,
    onDownloadBackup,
    onCancelReset,
    onPreviewReset,
    onInvalidateResetPreview,
    onConfirmReset,
  }: {
    server: string;
    updates: UpdateStatus | null;
    ups: UpsOverview | null;
    boot: BootSecurity | null | undefined;
    stats: SystemStats | null;
    host: VmHost | null;
    pools?: Pool[];
    smartPools?: string[];
    diskCount?: number;
    lastConfigBackupAt?: number | null;
    resetArmed?: boolean;
    resetPreview?: FactoryResetPreview | null;
    resetApplied?: boolean;
    resetBusy?: boolean;
    resetError?: string;
    upsTestBusy?: boolean;
    scheduleBusy?: boolean;
    overnightTime?: string;
    onInstallUpdate: () => void;
    onScheduleUpdateOnce: () => void;
    onCancelScheduledUpdate: () => void;
    onShowUpdateNotes: () => void;
    onUpdatePolicy: () => void;
    onCheckUpdates: () => void;
    onTestUps: () => void;
    onConfigureUps: () => void;
    onDownloadBackup: () => void;
    onCancelReset: () => void;
    onPreviewReset: (hostname: string, password: string) => void;
    onInvalidateResetPreview: () => void;
    onConfirmReset: (hostname: string, password: string) => void;
  } = $props();

  let typedName = $state("");
  let adminPassword = $state("");
  let previewedFor = $state<{ name: string; password: string } | null>(null);

  $effect(() => {
    if (!resetArmed) {
      typedName = "";
      adminPassword = "";
      previewedFor = null;
    }
  });

  $effect(() => {
    if (
      previewedFor &&
      (typedName.trim() !== previewedFor.name || adminPassword !== previewedFor.password)
    ) {
      previewedFor = null;
      onInvalidateResetPreview();
    }
  });

  const updateReady = $derived(isUpdateAvailable(updates));
  const checkFailed = $derived(!updateReady && !!updates?.lastCheck?.error);
  const offered = $derived(updates?.lastCheck?.release ?? null);
  const installed = $derived(updates?.installed ?? null);
  const topChanges = $derived((updates?.lastCheck?.changes ?? []).slice(0, 3));
  const updateSize = $derived(updates?.lastCheck?.sizeBytes ?? null);
  const scheduledInstallLabel = $derived.by(() => {
    const at = updates?.installAt;
    if (!at) return "";
    return new Date(at * 1000).toLocaleString(dateLocale(), {
      weekday: "short",
      hour: "2-digit",
      minute: "2-digit",
    });
  });

  const upsStateTone = $derived.by((): "success" | "warning" | "error" | "neutral" => {
    if (!ups) return "neutral";
    if (ups.shuttingDown || ups.status?.state === "low") return "error";
    if (
      ups.status?.state === "battery" ||
      ups.status?.state === "unreachable" ||
      ups.status?.replaceBattery
    ) {
      return "warning";
    }
    if (ups.status?.state === "mains") return "success";
    return "neutral";
  });

  const upsStateLabel = $derived.by(() => {
    if (!ups) return "";
    if (ups.shuttingDown) return t("power-ups-shutting-down");
    if (ups.status?.replaceBattery) return t("power-ups-replace");
    return t(`power-ups-badge-${ups.status?.state ?? "unknown"}`);
  });

  const memBytes = $derived(stats?.memoryTotalBytes ?? host?.memoryTotalBytes ?? null);
  const cpuCores = $derived(stats?.cpuCount ?? host?.cpus.length ?? null);
  const cpuLabel = $derived(host?.cpuModel?.trim() || (cpuCores ? `${cpuCores} cores` : ""));
  const uptimeText = $derived(formatUptimeShort(stats?.uptimeSeconds));
  const poolNames = $derived(Array.from(new Set([...pools.map((p) => p.name), ...smartPools, ...(resetPreview?.smartPools ?? [])])));
  const smartPoolSet = $derived(new Set(resetPreview?.smartPools ?? []));

  const credentialsValid = $derived(
    canConfirmFactoryReset({
      serverName: server || "server",
      typedName,
      password: adminPassword,
      backendSupported: true,
      busy: resetBusy,
    }),
  );

  function submitReset(event: Event) {
    event.preventDefault();
    if (!credentialsValid) return;
    if (!resetPreview) {
      previewedFor = { name: typedName.trim(), password: adminPassword };
      onPreviewReset(typedName.trim(), adminPassword);
    } else {
      onConfirmReset(typedName.trim(), adminPassword);
    }
  }
</script>

<aside class="rail" aria-label={t("settings-rail-label")}>
  {#if resetArmed}
    <section class="card danger" id="safety-reset-rail" aria-live="polite">
      <header class="card-head">
        <span class="title-with-icon danger-text">
          <Icon name="triangle-alert" size={16} />
          <strong>{t("settings-reset-rail-title")}</strong>
        </span>
      </header>

      {#if resetApplied}
        <div class="applied-box" role="status">
          <strong>{t("settings-reset-started")}</strong>
          <p class="meta">{t("settings-reset-rebooting-hint")}</p>
        </div>
      {:else}
        <ul class="safety-list">
          <li>
            <span class="check ok"><Icon name="circle-check" size={14} /></span>
            <div class="safety-copy">
              <strong>{t("settings-reset-safe-label")}</strong>
              {#if resetPreview}
                {#if resetPreview.pools.length}
                  <div class="chips">
                    {#each resetPreview.pools as pool (pool)}
                      <span class="chip">
                        {pool}{#if smartPoolSet.has(pool)} · Smart Pool{/if}
                      </span>
                    {/each}
                  </div>
                {/if}
                {#if resetPreview.kept.length}
                  <span>{resetPreview.kept.join(" · ")}</span>
                {/if}
                {#if resetPreview.shares.length}
                  <span class="muted">{t("settings-reset-kept-shares", { shares: resetPreview.shares.join(", ") })}</span>
                {/if}
              {:else}
                <span>{formatPoolSafetySummary(pools)}</span>
              {/if}
            </div>
          </li>
          <li>
            <span class="check" class:ok={lastConfigBackupAt !== null}>
              <Icon name={lastConfigBackupAt !== null ? "circle-check" : "file-lock"} size={14} />
            </span>
            <div class="safety-copy">
              <strong>{t("settings-reset-backup-label")}</strong>
              {#if lastConfigBackupAt !== null}
                <span>{t("settings-backup-saved-when", { when: relativeTime(lastConfigBackupAt) })}</span>
              {:else}
                <button type="button" class="inline-link" onclick={onDownloadBackup}>
                  {t("settings-reset-backup-now")}
                </button>
              {/if}
            </div>
          </li>
          <li>
            <span class="check bad"><Icon name="trash-2" size={14} /></span>
            <div class="safety-copy">
              <strong>{t("settings-reset-wiped-label")}</strong>
              <span>
                {resetPreview && resetPreview.erased.length
                  ? resetPreview.erased.join(" · ")
                  : t("settings-reset-wiped-items")}
              </span>
            </div>
          </li>
        </ul>

        <form class="reset-form" onsubmit={submitReset}>
          <TextField
            label={t("settings-reset-type-name", { server: server || "server" })}
            bind:value={typedName}
            placeholder={server || "server"}
            autocomplete="off"
          />
          <TextField
            label={t("settings-reset-password")}
            type="password"
            bind:value={adminPassword}
            autocomplete="current-password"
          />

          {#if resetError}
            <p class="error" role="alert">{resetError}</p>
          {/if}

          <div class="reset-actions">
            <Button onclick={onCancelReset}>{t("cancel")}</Button>
            {#if resetPreview}
              <Button
                type="submit"
                variant="destructive"
                icon="rotate-ccw"
                disabled={!credentialsValid}
              >
                {t("settings-reset-confirm")}
              </Button>
            {:else}
              <Button
                type="submit"
                variant="destructive"
                disabled={!credentialsValid}
              >
                {resetBusy ? t("loading") : t("settings-reset-preview-button")}
              </Button>
            {/if}
          </div>
        </form>
      {/if}
    </section>
  {:else}
    {#if updates && updates.supported}
      <section class="card" class:accent={updateReady} class:warn={checkFailed}>
        <header class="card-head">
          <span class="title-with-icon">
            <Icon name={updateReady ? "download" : checkFailed ? "triangle-alert" : updates.lastCheck?.at ? "circle-check" : "clock"} size={16} />
            <strong>
              {#if updateReady && offered}
                {t("settings-rail-update-ready", { sequence: offered.sequence })}
              {:else if checkFailed}
                {t("settings-rail-check-failed")}
              {:else if updates.lastCheck?.at}
                {t("settings-rail-up-to-date")}
              {:else}
                {t("updates-never-checked")}
              {/if}
            </strong>
          </span>
          {#if updateReady}
            <Badge tone="warning">{t("settings-rail-restart-required")}</Badge>
          {:else if checkFailed}
            <Badge tone="warning">{t("settings-rail-check-error-badge")}</Badge>
          {:else if installed}
            <Badge tone={updates.lastCheck?.at ? "success" : "neutral"}>Release #{installed.sequence}</Badge>
          {/if}
        </header>

        {#if updateReady && offered}
          {#if updates.lastCheck?.error}
            <p class="meta">{t("updates-check-error", { error: describeOperationError(updates.lastCheck.error) })}</p>
          {/if}
          <p class="meta">
            {#if installed}
              {t("settings-rail-update-transition", { from: installed.sequence, to: offered.sequence })}
            {:else}
              #{offered.sequence}
            {/if}
            {#if updateSize != null}
              · {bytes(updateSize)}
            {/if}
            {#if updates.source.fingerprint}
              · {t("settings-rail-signature-verified")}
            {/if}
          </p>
          <ul class="bullets">
            {#if failedToStart(updates)}
              <li>{t("updates-start-failed")}</li>
            {/if}
            {#if updates.lastCheck?.summary}
              <li>{updates.lastCheck.summary}</li>
            {/if}
            {#each topChanges as pkg (pkg.name)}
              <li>{pkg.name} {pkg.to ?? pkg.from ?? ""}</li>
            {/each}
            {#if installed}
              <li>{t("settings-rail-restore-point-auto", { sequence: installed.sequence })}</li>
            {/if}
          </ul>

          {#if updates.installAt}
            <div class="scheduled-pill" role="status">
              <span>{t("settings-rail-scheduled-at", { when: scheduledInstallLabel })}</span>
              <Button variant="ghost" disabled={scheduleBusy} onclick={onCancelScheduledUpdate}>
                {t("cancel")}
              </Button>
            </div>
          {/if}

          <div class="card-actions">
            <Button variant="primary" icon="download" onclick={onInstallUpdate}>
              {t(failedToStart(updates) ? "startup-retry" : "settings-rail-install-restart")}
            </Button>
            <Button onclick={onShowUpdateNotes}>{t("settings-rail-notes")}</Button>
          </div>

          {#if !updates.installAt}
            <div class="tonight-row">
              <Button variant="ghost" icon="clock" disabled={scheduleBusy} onclick={onScheduleUpdateOnce}>
                {t("settings-rail-install-tonight", { time: overnightTime })}
              </Button>
            </div>
          {/if}
        {:else if checkFailed && updates.lastCheck?.error}
          <p class="meta">{t("updates-check-error", { error: describeOperationError(updates.lastCheck.error) })}</p>
          <div class="card-actions">
            <Button disabled={updates.checking} onclick={onCheckUpdates}>
              {updates.checking ? t("updates-checking-short") : t("updates-check")}
            </Button>
          </div>
        {:else}
          <p class="meta">
            {#if updates.lastCheck?.at}
              {t("updates-up-to-date", { when: relativeTime(updates.lastCheck.at) })}
            {:else}
              {t("updates-never-checked")}
            {/if}
            {#if updates.kernel}
              · Linux {updates.kernel}
            {/if}
          </p>
          {#if updates.installAt}
            <div class="scheduled-pill" role="status">
              <span>{t("settings-rail-scheduled-at", { when: scheduledInstallLabel })}</span>
              <Button variant="ghost" disabled={scheduleBusy} onclick={onCancelScheduledUpdate}>
                {t("cancel")}
              </Button>
            </div>
          {/if}
          <div class="card-actions">
            <Button disabled={updates.checking} onclick={onCheckUpdates}>
              {updates.checking ? t("updates-checking-short") : t("updates-check")}
            </Button>
          </div>
        {/if}
        <button type="button" class="inline-link" onclick={onUpdatePolicy}>{t("settings-update-policy-title")} ›</button>
      </section>
    {/if}

    {#if ups && ups.settings.mode !== "off"}
      <section class="card">
        <header class="card-head">
          <span class="title-with-icon">
            <Icon name="battery-charging" size={16} />
            <strong>{ups.status?.model || t("power-ups")}</strong>
          </span>
          <span class="badge-pair">
            <Badge tone={upsStateTone}>{upsStateLabel}</Badge>
            {#if ups.status?.testing}
              <Badge tone="neutral">{t("settings-ups-testing")}</Badge>
            {/if}
          </span>
        </header>

        <div class="metrics">
          <div class="metric">
            <span class="metric-label">{t("settings-rail-ups-charge")}</span>
            <span class="metric-value">{ups.status?.charge != null ? `${Math.round(ups.status.charge)}%` : "—"}</span>
          </div>
          <div class="metric">
            <span class="metric-label">{t("settings-rail-ups-runtime")}</span>
            <span class="metric-value">
              {ups.status?.runtimeSeconds != null ? `${Math.round(ups.status.runtimeSeconds / 60)} min` : "—"}
            </span>
          </div>
          <div class="metric">
            <span class="metric-label">{t("settings-rail-ups-load")}</span>
            <span class="metric-value">{ups.status?.load != null ? `${Math.round(ups.status.load)}%` : "—"}</span>
          </div>
        </div>

        <div class="ups-footer">
          <p class="meta">
            {t("settings-rail-ups-threshold", {
              charge: ups.settings.charge,
              minutes: ups.settings.runtimeMinutes,
            })}
          </p>
          <span class="ups-actions">
            <Button
              variant="ghost"
              disabled={!canStartUpsSelfTest(ups) || upsTestBusy}
              onclick={onTestUps}
            >
              {ups.status?.testing ? t("settings-ups-testing") : t("settings-ups-self-test")}
            </Button>
            <Button variant="ghost" onclick={onConfigureUps}>{t("settings-configure")}</Button>
          </span>
        </div>
      </section>
    {/if}

    <section class="card">
      <header class="card-head">
        <span class="title-with-icon">
          <Icon name="cpu" size={16} />
          <strong>{t("settings-rail-hardware-title")}</strong>
        </span>
      </header>

      <div class="hw-lines">
        {#if cpuLabel || memBytes}
          <p class="hw-primary">
            {#if cpuLabel}<strong>{cpuLabel}</strong>{/if}
            {#if cpuCores && host?.cpuModel}
              <span class="muted"> ({cpuCores}c)</span>
            {/if}
            {#if memBytes}
              {#if cpuLabel}{" · "}{/if}<strong>{binaryBytes(memBytes)}</strong>
            {/if}
          </p>
        {/if}

        <p class="meta">
          {[boot?.encryption ? "LUKS2" : "", diskCount > 0 ? t("settings-rail-disks", { count: diskCount }) : ""].filter(Boolean).join(" · ")}
          {#if poolNames.length > 0}
            {" "}({poolNames.join(", ")})
          {/if}
        </p>

        <p class="meta">
          {[
            uptimeText ? t("settings-rail-uptime", { uptime: uptimeText }) : "",
            updates?.restorePoint?.before
              ? t("settings-rail-restore-point", { sequence: updates.restorePoint.before.sequence })
              : "",
            lastConfigBackupAt !== null
              ? t("settings-backup-saved-when", { when: relativeTime(lastConfigBackupAt) })
              : "",
          ]
            .filter(Boolean)
            .join(" · ") || (updates?.kernel ? `Linux ${updates.kernel}` : "")}
        </p>
      </div>
    </section>
  {/if}
</aside>

<style>
  .rail {
    display: flex;
    flex-direction: column;
    gap: var(--enz-space-6);
  }
  .card {
    background: var(--enz-surface);
    border: var(--enz-stroke-hairline) solid var(--enz-border);
    border-radius: var(--enz-shape-card);
    padding: var(--enz-space-7);
    display: flex;
    flex-direction: column;
    gap: var(--enz-space-5);
  }
  .card.accent {
    border-color: color-mix(in srgb, var(--enz-accent) 45%, var(--enz-border));
    background: color-mix(in srgb, var(--enz-accent-soft) 24%, var(--enz-surface));
  }
  .card.warn {
    border-color: color-mix(in srgb, var(--enz-warning) 45%, var(--enz-border));
    background: color-mix(in srgb, var(--enz-warning-soft) 22%, var(--enz-surface));
  }
  .card.danger {
    border-color: color-mix(in srgb, var(--enz-danger) 48%, var(--enz-border));
    background: color-mix(in srgb, var(--enz-danger-soft) 22%, var(--enz-surface));
  }
  .card-head {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: var(--enz-space-4);
    flex-wrap: wrap;
  }
  .badge-pair {
    display: inline-flex;
    align-items: center;
    gap: var(--enz-space-2);
    flex-wrap: wrap;
  }
  .title-with-icon {
    display: inline-flex;
    align-items: center;
    gap: var(--enz-space-3);
    font-size: var(--enz-text-body);
    color: var(--enz-text);
  }
  .danger-text {
    color: var(--enz-danger);
  }
  .meta {
    margin: 0;
    font-size: var(--enz-text-footnote);
    color: var(--enz-text-muted);
    line-height: 1.45;
  }
  .bullets {
    margin: 0;
    padding-inline-start: var(--enz-space-8);
    display: flex;
    flex-direction: column;
    gap: var(--enz-space-2);
    font-size: var(--enz-text-footnote);
    color: var(--enz-text);
  }
  .scheduled-pill {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: var(--enz-space-3);
    padding: var(--enz-space-3) var(--enz-space-4);
    border-radius: var(--enz-shape-row);
    background: var(--enz-surface);
    border: var(--enz-stroke-hairline) solid var(--enz-border);
    font-size: var(--enz-text-footnote);
    color: var(--enz-text);
  }
  .card-actions {
    display: flex;
    align-items: center;
    gap: var(--enz-space-4);
    flex-wrap: wrap;
  }
  .card-actions :global(button:first-child) {
    flex: 1 1 auto;
  }
  .tonight-row {
    display: flex;
    justify-content: flex-start;
    margin-top: calc(var(--enz-space-2) * -1);
  }
  .metrics {
    display: grid;
    grid-template-columns: repeat(3, minmax(0, 1fr));
    gap: var(--enz-space-4);
  }
  .metric {
    background: var(--enz-background);
    border-radius: var(--enz-shape-row);
    padding: var(--enz-space-4) var(--enz-space-5);
    display: flex;
    flex-direction: column;
    gap: var(--enz-space-1);
  }
  .metric-label {
    font-size: var(--enz-text-label);
    color: var(--enz-text-muted);
  }
  .metric-value {
    font-size: var(--enz-text-section);
    font-weight: var(--enz-weight-bold);
    color: var(--enz-text);
    font-variant-numeric: tabular-nums;
  }
  .ups-footer {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: var(--enz-space-3);
    flex-wrap: wrap;
  }
  .ups-actions {
    display: inline-flex;
    align-items: center;
    gap: var(--enz-space-2);
  }
  .hw-lines {
    display: flex;
    flex-direction: column;
    gap: var(--enz-space-2);
  }
  .hw-primary {
    margin: 0;
    font-size: var(--enz-text-body);
    color: var(--enz-text);
  }
  .muted {
    color: var(--enz-text-muted);
  }
  .safety-list {
    list-style: none;
    margin: 0;
    padding: var(--enz-space-5);
    background: var(--enz-surface);
    border: var(--enz-stroke-hairline) solid var(--enz-border);
    border-radius: var(--enz-shape-row);
    display: flex;
    flex-direction: column;
    gap: var(--enz-space-4);
    font-size: var(--enz-text-footnote);
  }
  .safety-list li {
    display: flex;
    align-items: flex-start;
    gap: var(--enz-space-3);
    line-height: 1.4;
  }
  .safety-copy {
    display: flex;
    flex-direction: column;
    gap: var(--enz-space-2);
    min-width: 0;
  }
  .chips {
    display: flex;
    flex-wrap: wrap;
    gap: var(--enz-space-2);
  }
  .chip {
    padding: 1px var(--enz-space-3);
    border-radius: var(--enz-shape-badge);
    background: var(--enz-success-soft);
    color: var(--enz-success);
    font-size: var(--enz-text-label);
    font-weight: var(--enz-weight-semibold);
  }
  .check {
    display: inline-flex;
    align-items: center;
    margin-top: 1px;
    color: var(--enz-text-muted);
    flex: none;
  }
  .check.ok {
    color: var(--enz-success);
  }
  .check.bad {
    color: var(--enz-danger);
  }
  .inline-link {
    border: 0;
    padding: 0;
    background: none;
    color: var(--enz-accent);
    font: inherit;
    font-weight: var(--enz-weight-medium);
    cursor: pointer;
    text-decoration: underline;
    text-align: start;
  }
  .reset-form {
    display: flex;
    flex-direction: column;
    gap: var(--enz-space-5);
  }
  .reset-actions {
    display: grid;
    grid-template-columns: 1fr 1.3fr;
    gap: var(--enz-space-4);
  }
  .applied-box {
    display: flex;
    flex-direction: column;
    gap: var(--enz-space-2);
    padding: var(--enz-space-5);
    border-radius: var(--enz-shape-row);
    background: var(--enz-surface);
    border: var(--enz-stroke-hairline) solid var(--enz-border);
  }
  .error {
    margin: 0;
    color: var(--enz-error);
    font-size: var(--enz-text-label);
  }
</style>
