<script lang="ts">
  import { onMount } from "svelte";
  import { answered, api, runPlanned } from "../lib/api/client";
  import { t } from "../lib/i18n";
  import { AuthCard, Button } from "../lib/ui";

  let { finish }: { finish: () => void } = $props();
  let stage = $state("checking");
  let sequence = $state(0);
  let progress = $state("");
  let active = true;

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
    } catch { /* Setup works offline. */ }
    stage = "failed";
  }

  async function install() {
    if (!sequence || stage !== "ready") return;
    stage = "applying";
    try {
      const plan = await answered(api.plan("system-update", { sequence, setup: true }));
      const result = await runPlanned(plan, { onprogress: step => { progress = step; } });
      if (result.state !== "completed") { stage = "failed"; return; }
      progress = "restart";
      let missed = 0;
      const end = Date.now() + 300_000;
      while (active && Date.now() < end) {
        await new Promise(resolve => setTimeout(resolve, 2000));
        try {
          await answered(api.health(), 5000);
          if (missed > 1) break;
          missed = 0;
        } catch { missed++; }
      }
      if (active) location.reload();
    } catch { stage = "failed"; }
  }
</script>

<AuthCard title={t("setup-update-title")} intro={stage === "failed" ? t(sequence ? "change-failed-unknown" : "setup-update-failed") : ""}>
  {#if stage !== "failed"}
    <p role="status">{stage === "applying" ? t(progress ? `step-${progress}` : "change-running")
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
