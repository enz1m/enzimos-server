<script lang="ts">
  import { onMount } from "svelte";
  import { answered, api, ApiFailure, runPlanned } from "../lib/api/client";
  import { t } from "../lib/i18n";
  import { AuthCard, Button } from "../lib/ui";

  let { finish }: { finish: () => void } = $props();
  let stage = $state("checking");
  let sequence = $state(0);
  let progress = $state("");
  let active = true;
  let installFailed = $state(false);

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
        const release = status.lastCheck?.release;
        stage = status.setupUpdate ?? (status.checking ? "checking" : "failed");
        if (stage === "ready" && release && status.installed && release.sequence > status.installed.sequence) {
          sequence = release.sequence;
          return;
        }
        if (stage === "failed") {
          if (release && release.sequence === status.installed?.sequence) finish();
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
    if (!sequence || stage !== "ready") return;
    stage = "applying";
    try {
      const plan = await answered(api.plan("system-update", { sequence, setup: true }));
      const result = await runPlanned(plan, {
        onprogress: step => { progress = step; },
        onlost: lost => { if (lost) progress = "setup-update-starting"; },
      });
      if (result.state !== "completed") { installFailed = true; stage = "failed"; return; }
      if (active) location.reload();
    } catch (e) {
      if (e instanceof ApiFailure && e.status === 401) return location.reload();
      stage = "failed";
    }
  }
</script>

<AuthCard title={t("setup-update-title")} intro={stage === "failed" ? t(installFailed ? "updates-not-installed" : sequence ? "updates-check-failed" : "setup-update-failed") : ""}>
  {#if stage !== "failed"}
    <p role="status">{stage === "applying" ? t(progress === "setup-update-starting" ? progress : progress ? `step-${progress}` : "change-running")
      : stage === "ready" ? t("setup-update-ready", { sequence })
      : stage === "starting" ? t("setup-update-starting")
      : stage === "downloading" ? t("step-update-download") : t("updates-checking-short")}</p>
    {#if stage !== "ready"}<progress aria-label={t("setup-update-title")}></progress>{/if}
  {/if}
  {#if stage !== "applying"}
    <div>
      {#if stage === "failed"}
        <Button variant="primary" onclick={finish}>{t("servers-link-continue")}</Button>
      {:else}
        <Button onclick={finish}>{t("setup-update-later")}</Button>
        <Button variant="primary" disabled={!sequence} onclick={install}>{t("setup-update-install")}</Button>
      {/if}
    </div>
  {/if}
</AuthCard>

<style>
  progress { width: 100%; }
  div { display: flex; flex-wrap: wrap; gap: var(--enz-space-4); margin-top: var(--enz-space-7); }
</style>
