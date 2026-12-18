<script lang="ts">
  // Power actions for one VM. Forcing it off asks first, and so does any
  // stopping action from a list row, where one tap is easy to make by mistake.
  import { finished } from "../api/client";
  import type { VmState } from "../api/generated/VmState";
  import { describe, describeOperationError } from "../errors";
  import { t } from "../i18n";
  import { Button, Dialog, IconButton, showToast } from "../ui";
  import { actionIcon, actionsFor } from "./labels";
  import { source } from "./source";

  let { name, status, template = false, compact = false, ondone }: {
    name: string;
    status: VmState;
    template?: boolean;
    /** Icon buttons, for list rows. */
    compact?: boolean;
    ondone?: () => void;
  } = $props();
  let busy = $state("");
  let asking = $state("");
  let confirmOpen = $state(false);
  const actions = $derived(template ? [] : actionsFor(status));
  const primary = $derived(actions[0]);

  async function run(action: string) {
    const risky = action === "force-off" || (compact && action !== "start" && action !== "resume");
    if (risky && asking !== action) {
      asking = action;
      confirmOpen = true;
      return;
    }
    asking = "";
    confirmOpen = false;
    busy = action;
    try {
      const op = await finished(await source.power(name, action));
      if (op.state === "completed") showToast("success", t(`vm-power-done-${action}`, { name }));
      else showToast("error", t("vm-power-failed", { name }), describeOperationError(op.error, op.result));
    } catch (e) {
      showToast("error", t("vm-power-failed", { name }), describe(e));
    } finally {
      busy = "";
      ondone?.();
    }
  }
</script>

{#if compact}
  {#if primary}
    <IconButton icon={actionIcon[primary]} label={t(`vm-action-${primary}`)} disabled={!!busy} onclick={(e) => { e.stopPropagation(); run(primary); }} />
  {/if}
{:else}
  <div class="buttons">
    {#each actions as action, i (action)}
      <Button
        variant={i === 0 ? "primary" : action === "force-off" ? "destructive" : "default"}
        icon={actionIcon[action]}
        disabled={!!busy}
        onclick={() => run(action)}
      >{busy === action ? t("vm-working") : t(`vm-action-${action}`)}</Button>
    {/each}
  </div>
{/if}

<Dialog bind:open={confirmOpen} title={t(asking === "force-off" ? "vm-force-off-title" : `vm-confirm-${asking || "shutdown"}`, { name })}>
  <p class="text">{t(asking === "force-off" ? "vm-force-off-body" : "vm-confirm-body")}</p>
  {#snippet actions()}
    <Button autofocus onclick={() => { confirmOpen = false; asking = ""; }}>{t("cancel")}</Button>
    <Button variant={asking === "force-off" ? "destructive" : "primary"} onclick={() => run(asking)}>{t(`vm-action-${asking || "shutdown"}`)}</Button>
  {/snippet}
</Dialog>

<style>
  .buttons { display: flex; flex-wrap: wrap; gap: var(--enz-space-3); }
  .text { margin: 0; color: var(--enz-text); }
</style>
