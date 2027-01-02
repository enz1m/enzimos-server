<script lang="ts">
  import { onMount } from "svelte";
  import { answered, api, ApiFailure, runPlanned } from "../lib/api/client";
  import { t } from "../lib/i18n";
  import { AuthCard, Button, Switch } from "../lib/ui";

  let { finish }: { finish: () => void } = $props();
  let stage = $state("checking");
  let sequence = $state(0);
  let progress = $state("");
  let active = true;
  let unavailable = $state(false);
  let installFailed = $state(false);
  let automatic = $state(true);
  let saving = $state(false);
  let saveFailed = $state(false);
  let automaticTime = $state("03:30");
  let changed = false;

  async function saveChoice(enabled: boolean) {
    const before = automatic;
    automatic = enabled;
    saving = true;
    saveFailed = false;
    changed = true;
    try {
      await answered(api.setUpdateSchedule({ enabled, time: automaticTime }));
    } catch (e) {
      if (e instanceof ApiFailure && e.status === 401) location.reload();
      automatic = before;
      saveFailed = true;
    } finally {
      saving = false;
    }
  }

  async function complete() {
    if (saving || stage === "applying") return;
    saving = true;
    saveFailed = false;
    try {
      await answered(api.finishUpdateSetup());
      finish();
    } catch (e) {
      if (e instanceof ApiFailure && e.status === 401) location.reload();
      saveFailed = true;
    } finally {
      saving = false;
    }
  }

  onMount(() => {
    void check();
    return () => { active = false; };
  });

  async function check() {
    const end = Date.now() + 480_000;
    try {
      while (active && Date.now() < end) {
        const status = await answered(api.updates(), 8000);
        if (!active) return;
        if (!changed) {
          automatic = status.schedule.enabled;
          automaticTime = status.schedule.time;
        }
        unavailable = status.lastCheck?.error === "download-unavailable";
        const release = status.lastCheck?.release;
        stage = status.setupUpdate ?? (status.checking ? "checking" : "failed");
        if (stage === "ready" && release && status.installed && release.sequence > status.installed.sequence) {
          sequence = release.sequence;
          return;
        }
        if (stage === "failed") {
          if (!status.lastCheck?.error && release && release.sequence === status.installed?.sequence) stage = "current";
          return;
        }
        await new Promise(resolve => setTimeout(resolve, 1500));
      }
    } catch (e) {
      if (e instanceof ApiFailure && e.status === 401) return location.reload();
    }
    stage = "failed";
  }

  async function install() {
    if (!sequence || stage !== "ready" || saving) return;
    stage = "applying";
    try {
      const plan = await answered(api.plan("system-update", { sequence, setup: true }));
      const result = await runPlanned(plan, {
        onprogress: step => { progress = step; },
        onlost: lost => { if (lost) progress = "setup-update-starting"; },
      });
      if (result.state !== "completed") { unavailable = result.error === "download-unavailable"; installFailed = true; stage = "failed"; return; }
      if (active) {
        await answered(api.finishUpdateSetup());
        location.reload();
      }
    } catch (e) {
      if (e instanceof ApiFailure && e.status === 401) return location.reload();
      stage = "failed";
    }
  }
</script>

<AuthCard title={t("setup-update-title")} intro={stage === "failed" ? unavailable ? t("setup-download-unavailable") : t(installFailed ? "updates-not-installed" : sequence ? "updates-check-failed" : "setup-update-failed") : ""}>
  {#if stage !== "failed"}
    <p role="status">{stage === "applying" ? t(progress === "setup-update-starting" ? progress : progress ? `step-${progress}` : "change-running")
      : stage === "current" ? t("setup-update-current")
      : stage === "ready" ? t("setup-update-ready", { sequence })
      : stage === "starting" ? t("setup-update-starting")
      : stage === "downloading" ? t("step-update-download") : t("updates-checking-short")}</p>
    {#if stage !== "ready" && stage !== "current"}<progress aria-label={t("setup-update-title")}></progress>{/if}
  {/if}
  {#if stage !== "applying"}
    <div class="automatic">
      <span>
        <strong>{t("setup-update-automatic")}</strong>
        <small>{t("setup-update-automatic-hint", { time: automaticTime })}</small>
      </span>
      <Switch checked={automatic} onchange={saveChoice} disabled={saving} label={t("setup-update-automatic")} />
    </div>
    {#if saveFailed}<p role="alert">{t("updates-schedule-failed")}</p>{/if}
    <div class="actions">
      {#if stage === "failed" || stage === "current"}
        <Button variant="primary" disabled={saving} onclick={complete}>{t("servers-link-continue")}</Button>
      {:else}
        <Button disabled={saving} onclick={complete}>{t("setup-update-later")}</Button>
        <Button variant="primary" disabled={!sequence || saving} onclick={install}>{t("setup-update-install")}</Button>
      {/if}
    </div>
  {/if}
</AuthCard>

<style>
  progress { width: 100%; }
  .automatic { display: flex; align-items: center; justify-content: space-between; gap: var(--enz-space-4); margin-top: var(--enz-space-5); }
  small { display: block; margin-top: var(--enz-space-1); }
  .actions { display: flex; flex-wrap: wrap; gap: var(--enz-space-4); margin-top: var(--enz-space-7); }
</style>
