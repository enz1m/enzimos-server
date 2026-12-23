<script lang="ts">
  // Changes what every place saves. A place keeps what only it leaves out.
  import { untrack } from "svelte";
  import { api } from "../api/client";
  import { describe } from "../errors";
  import { t } from "../i18n";
  import type { Source } from "../settings/cloudRestore";
  import { Button, Dialog } from "../ui";
  import type { CloudStatus } from "./model";
  import { changed } from "./overview";
  import WhatList from "./WhatList.svelte";

  let {
    open = $bindable(false),
    dests,
    sources,
    out,
    failed = false,
    onchanged,
  }: {
    open?: boolean;
    dests: CloudStatus[];
    sources: Source[];
    /** What no place saves now. */
    out: string[];
    failed?: boolean;
    onchanged: () => void;
  } = $props();

  let except = $state<string[]>([]);
  let before: string[] = [];
  let busy = $state(false), error = $state("");
  $effect(() => {
    if (open) untrack(() => {
      except = before = [...out];
      error = "";
    });
  });

  async function save() {
    busy = true;
    error = "";
    try {
      const add = before.filter((id) => !except.includes(id));
      const drop = except.filter((id) => !before.includes(id));
      for (const dest of dests) await api.cloudBackup("policy", { destinationId: dest.id, policy: changed(dest.plan!.policy, add, drop, sources) });
      open = false;
      onchanged();
    } catch (e) {
      error = describe(e);
    } finally {
      busy = false;
    }
  }
</script>

<Dialog bind:open icon="shield" dismissible={!busy} title={t("backup-setup-what-title")}>
  <div class="stack">
    {#if error}<p class="alert" role="alert">{error}</p>{/if}
    <WhatList bind:except {sources} {failed} stops={dests.some((d) => d.plan?.policy.all)} />
    <p>{t("backups-change-hint")}</p>
  </div>
  {#snippet actions()}
    <Button disabled={busy} onclick={() => (open = false)}>{t("ui-cloud-cancel")}</Button>
    <Button variant="primary" disabled={busy || (sources.every((s) => except.includes(s.id)) && except.includes("config"))} onclick={save}>{t("ui-cloud-save-plan")}</Button>
  {/snippet}
</Dialog>

<style>
  .stack { display: grid; gap: var(--enz-space-5); min-width: 0; }
  p { margin: 0; font-size: var(--enz-text-footnote); color: var(--enz-text-muted); }
  .alert { padding: 8px 12px; border-radius: var(--enz-radius-md); background: var(--enz-danger-soft); color: var(--enz-tone-error-fg); }
</style>
