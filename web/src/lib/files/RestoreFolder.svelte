<script lang="ts">
  // Bring a whole folder or share back from an earlier version: first compare
  // and say what changes, then restore file by file.
  import { onMount } from "svelte";
  import { keepAsking, type files as liveFiles, type FolderRestore, type RestoreResult } from "../api/client";
  import { describe } from "../errors";
  import { bytes } from "../format";
  import { t } from "../i18n";
  import { Button, Dialog, Row, showToast } from "../ui";

  type Props = {
    api: Pick<typeof liveFiles, "restoreFolder" | "restoreStatus" | "cancelRestore">;
    share: string; name: string; path: string; snapshot: string; when: string;
    ondone: () => void;
    onclose: () => void;
  };
  let { api, share, name, path, snapshot, when, ondone, onclose }: Props = $props();

  let open = $state(true);
  let metadataSkipped = $state<string[]>([]);
  let plan = $state<FolderRestore | null>(null);
  let job = $state("");
  let progress = $state("");
  let error = $state("");
  let cancelled = false;
  const files = $derived((plan?.missing ?? 0) + (plan?.changed ?? 0));
  const counts = $derived(plan && !plan.done ? (["missing", "changed", "equal", "skipped", "kept"] as const).filter((k) => plan![k] > 0 || k === "missing" || k === "changed") : []);

  async function run(merge: string) {
    error = "";
    progress = t("files-restore-checking");
    try {
      let result: RestoreResult = await api.restoreFolder(share, snapshot, path, merge);
      while ("job" in result) {
        job = result.job;
        if (cancelled) await api.cancelRestore(share, job);
        if (merge !== "review") progress = t("files-restore-progress", { count: result.files ?? 0, size: bytes(result.bytes ?? 0) });
        await new Promise((resolve) => setTimeout(resolve, 500));
        const id = result.job;
        result = await keepAsking(() => api.restoreStatus(share, id));
      }
      metadataSkipped = result.metadataSkipped ?? [];
      plan = result.merge ?? null;
      if (!plan?.done) return;
      ondone();
      if (plan.issues.length || metadataSkipped.length) return;
      showToast("success", t("files-restored", { count: plan.copied }));
      onclose();
    } catch (e) {
      if (merge !== "review") ondone();
      if (cancelled) onclose();
      else {
        plan = null;
        error = describe(e);
      }
    } finally {
      job = "";
      progress = "";
    }
  }
  function cancel() {
    if (!progress) return onclose();
    cancelled = true;
    if (job) api.cancelRestore(share, job).catch((e) => (error = describe(e)));
  }
  onMount(() => void run("review"));
</script>

<Dialog bind:open icon="history" dismissible={false} title={plan?.done ? t("files-restore-done-title") : t("files-restore-folder-title", { name })}>
  <div class="body">
    {#if plan?.done}
      <p>{t("files-restored", { count: plan.copied })}</p>
      {#if metadataSkipped.length}
        <p>{t("files-missing-attributes")}</p>
        <ul>{#each metadataSkipped as path, i (i)}<li>{path}</li>{/each}</ul>
      {/if}
    {:else}
      <p>{t("files-restore-folder-body", { when })}</p>
    {/if}
    {#if counts.length && !progress}
      <div>
        {#each counts as k (k)}
          <Row title={t(`files-restore-${k}`)}>{#snippet trailing()}{plan![k].toLocaleString()}{/snippet}</Row>
        {/each}
      </div>
      {#if files === 0}
        <p>{t("files-restore-nothing")}</p>
      {:else}
        <p class:error={!plan!.fits}>{t(plan!.fits ? "files-restore-space" : "files-restore-no-space", { needed: bytes(plan!.needed), free: bytes(plan!.available) })}</p>
      {/if}
    {/if}
    {#each [true, false] as kept (kept)}
      {@const left = plan && !progress ? plan.issues.filter((i) => i.kept === kept) : []}
      {#if left.length}
        <p>{t(kept ? "files-restore-kept" : "files-restore-skipped")}</p>
        <ul>{#each left as i, n (n)}<li>{i.path}</li>{/each}{#if plan!.skipped + plan!.kept > plan!.issues.length}<li>…</li>{/if}</ul>
      {/if}
    {/each}
    {#if progress}<p role="status">{progress}</p>{/if}
    {#if error}<p class="error" role="alert">{error}</p>{/if}
  </div>
  {#snippet actions()}
    {#if plan?.done || (plan && !files && !progress)}
      <Button autofocus onclick={onclose}>{t("close")}</Button>
    {:else}
      <Button autofocus onclick={cancel}>{t("cancel")}</Button>
      {#if error}
        <Button variant="primary" onclick={() => run("review")}>{t("files-restore-check-again")}</Button>
      {:else}
        <Button variant="primary" disabled={!plan?.fits || !!progress} onclick={() => run(plan!.review)}>{t("files-restore-confirm")}</Button>
      {/if}
    {/if}
  {/snippet}
</Dialog>

<style>
  .body { display: flex; flex-direction: column; gap: var(--enz-space-5); }
  p { margin: 0; color: var(--enz-text-muted); }
  p.error { color: var(--enz-error); }
  ul { margin: 0; padding-inline-start: var(--enz-space-8); max-height: 30vh; overflow: auto; overflow-wrap: anywhere; }
</style>
