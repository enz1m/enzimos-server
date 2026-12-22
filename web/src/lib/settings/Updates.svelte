<script lang="ts">
  // System updates: what the server runs, checking for a newer release and
  // installing it, the restore point, and automatic updates.
  import { onMount, untrack } from "svelte";
  import { api } from "../api/client";
  import type { UpdateSchedule } from "../api/generated/UpdateSchedule";
  import type { UpdateStatus } from "../api/generated/UpdateStatus";
  import { describe, describeOperationError } from "../errors";
  import { day, relativeTime } from "../format";
  import { t } from "../i18n";
  import ChangeDialog from "../storage/ChangeDialog.svelte";
  import { Badge, Button, Row, Section, Select, Switch, showToast } from "../ui";

  let {
    load = api.updates,
    check = api.checkUpdates,
    saveSchedule = api.setUpdateSchedule,
  }: {
    load?: () => Promise<UpdateStatus>;
    check?: () => Promise<UpdateStatus>;
    saveSchedule?: (schedule: UpdateSchedule) => Promise<UpdateSchedule>;
  } = $props();

  let status = $state<UpdateStatus | null>(null);
  let error = $state("");
  let mirror = $state("");
  let timer: ReturnType<typeof setTimeout> | undefined;

  async function refresh() {
    try {
      status = await load();
      error = "";
      clearTimeout(timer);
      if (status.checking) timer = setTimeout(refresh, 2000);
    } catch (e) {
      error = describe(e);
    }
  }
  onMount(() => {
    refresh();
    return () => clearTimeout(timer);
  });

  async function checkNow() {
    try {
      status = await check();
      clearTimeout(timer);
      timer = setTimeout(refresh, 1500);
    } catch (e) {
      showToast("error", t("updates-check-failed"), describe(e));
    }
  }

  const offered = $derived(status?.lastCheck?.release ?? null);
  const available = $derived(
    !!offered && !!status?.lastCheck?.changes.length && (!status?.installed || offered.sequence > status.installed.sequence),
  );
  const installedText = $derived(
    status?.installed ? t("updates-release", { sequence: status.installed.sequence, released: day(status.installed.released) }) : t("updates-release-unknown"),
  );
  const checkText = $derived.by(() => {
    const c = status?.lastCheck;
    if (status?.checking) return t("updates-checking");
    if (!c) return t("updates-never-checked");
    if (c.error) return t("updates-check-error", { error: describeOperationError(c.error) });
    if (available && offered) return t("updates-available", { sequence: offered.sequence });
    return t("updates-up-to-date", { when: relativeTime(c.at) });
  });

  // Every half hour of the day, for automatic updates.
  const times = Array.from({ length: 48 }, (_, i) => `${String(Math.floor(i / 2)).padStart(2, "0")}:${i % 2 ? "30" : "00"}`);
  async function setSchedule(next: UpdateSchedule) {
    try {
      const saved = await saveSchedule(next);
      if (status) status = { ...status, schedule: saved };
    } catch (e) {
      showToast("error", t("updates-schedule-failed"), describe(e));
    }
  }
  let time = $state("03:30");
  $effect(() => {
    const s = status?.schedule;
    if (s) untrack(() => (time = s.time));
  });
  $effect(() => {
    const chosen = time;
    const s = untrack(() => status?.schedule);
    if (s && s.time !== chosen) untrack(() => setSchedule({ enabled: s.enabled, time: chosen }));
  });

  let updating = $state(false);
  let rollingBack = $state(false);
  let resetting = $state(false);
</script>

<Section title={t("updates-title")} description={t("updates-description")}>
  {#if error && !status}
    <Row icon="triangle-alert" title={t("updates-unavailable")} subtitle={error} />
  {:else if status && !status.supported}
    <Row icon="triangle-alert" title={t("updates-unsupported")} subtitle={t("updates-unsupported-hint")}>
      {#snippet trailing()}<Badge tone="warning">{t("updates-reinstall-needed")}</Badge>{/snippet}
    </Row>
  {:else if status}
    <Row icon="package" title={installedText} subtitle={checkText}>
      {#snippet trailing()}
        {#if available}
          <Button variant="primary" onclick={() => (updating = true)}>{t("updates-install")}</Button>
        {:else}
          <Button disabled={status?.checking} onclick={checkNow}>{status?.checking ? t("updates-checking-short") : t("updates-check")}</Button>
        {/if}
      {/snippet}
    </Row>
    {#if status.restorePoint}
      <Row
        icon="history"
        title={t("updates-restore-point")}
        subtitle={status.restorePoint.before
          ? t("updates-restore-point-hint", { sequence: status.restorePoint.before.sequence, when: relativeTime(status.restorePoint.createdAt) })
          : t("updates-restore-point-hint-unknown", { when: relativeTime(status.restorePoint.createdAt) })}
      >
        {#snippet trailing()}<Button onclick={() => (rollingBack = true)}>{t("updates-roll-back")}</Button>{/snippet}
      </Row>
    {:else}
      <Row icon="history" title={t("updates-no-restore-point")} subtitle={t("updates-no-restore-point-hint")} />
    {/if}
    <Row icon="clock" title={t("updates-automatic")} subtitle={t(status.schedule.enabled ? "updates-automatic-hint-on" : "updates-automatic-hint-off")}>
      {#snippet trailing()}
        <span class="schedule">
          <Select label={t("updates-automatic-time")} bind:value={time} disabled={!status?.schedule.enabled} options={times.map((v) => ({ value: v, label: v }))} />
          {#key status?.schedule.enabled}
            <Switch size="row" label={t("updates-automatic")} checked={status?.schedule.enabled ?? false} onchange={(on) => setSchedule({ enabled: on, time })} />
          {/key}
        </span>
      {/snippet}
    </Row>
    <Row icon="globe" title="Update mirror" subtitle={status.source.url}>
      {#snippet trailing()}<Button onclick={() => {mirror=status?.source.url ?? ""; resetting=true;}}>Change mirror</Button>{/snippet}
    </Row>
  {:else}
    <Row icon="download" title={t("loading")} />
  {/if}
</Section>

<ChangeDialog
  bind:open={updating}
  title={t("updates-install-title", { sequence: offered?.sequence ?? 0 })}
  confirm={t("updates-install-confirm")}
  done={t("updates-installed")}
  request={() => (offered ? { operation: "system-update", params: { sequence: offered.sequence } } : null)}
  ondone={refresh}
/>
<ChangeDialog
  bind:open={rollingBack}
  title={t("updates-roll-back-title")}
  confirm={t("updates-roll-back-confirm")}
  destructive
  done={t("updates-rolling-back")}
  request={() => ({ operation: "system-rollback", params: {} })}
  ondone={refresh}
/>
<ChangeDialog
  bind:open={resetting}
  title="Update mirror"
  confirm="Save mirror"
  done="Update mirror saved"
  request={() => ({operation:"update-source",params:mirror.trim()?{url:mirror.trim()}:{}})}
  ondone={refresh}
>
  {#snippet form()}
    <label>Channel URL<input type="url" bind:value={mirror} /></label>
    <p>Leave blank to use the locally configured source. The signing key stays the same.</p>
  {/snippet}
</ChangeDialog>

<style>
  .schedule { display: inline-flex; align-items: center; gap: var(--enz-space-4); }
</style>
