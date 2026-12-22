<script lang="ts">
  // The code a computer is waiting for while it pairs. Shown in the
  // dashboard to the account that is pairing and to administrators, and on
  // the server's own screen.
  import type { PendingPairing } from "../api/generated/PendingPairing";
  import { api } from "../api/client";
  import { describe } from "../errors";
  import { t } from "../i18n";
  import { Button, Dialog, Icon, showToast } from "../ui";

  let {
    pending,
    ondismiss,
    cancellable = true,
  }: {
    pending: PendingPairing[];
    ondismiss: (id: string) => void;
    /** False on the server's own screen, where nobody is signed in. */
    cancellable?: boolean;
  } = $props();
  async function cancel(id: string) {
    try {
      await api.cancelPairing(id);
      ondismiss(id);
    } catch (e) {
      showToast("error", t("pairing-cancel-failed"), describe(e));
    }
  }
  const shown = $derived(pending[0]);
  let now = $state(Date.now() / 1000);
  $effect(() => {
    const timer = setInterval(() => (now = Date.now() / 1000), 1000);
    return () => clearInterval(timer);
  });
  const left = $derived(shown ? Math.max(0, Math.round(shown.expiresAt - now)) : 0);
  const minutes = $derived(`${Math.floor(left / 60)}:${String(left % 60).padStart(2, "0")}`);
  let open = $state(false);
  $effect(() => {
    open = !!shown;
  });
</script>

{#if shown}
  <Dialog bind:open icon="laptop" title={t(shown.serverLink ? "pairing-link-title" : "pairing-code-title", { device: shown.deviceName })} dismissible>
    <p class="body">{t(shown.serverLink ? "pairing-link-body" : "pairing-code-body", { account: shown.account, device: shown.deviceName })}</p>
    <p class="code" aria-label={t("pairing-code-label")}>{shown.code}</p>
    <p class="expires">{t("pairing-code-expires", { time: minutes })}</p>
    <p class="hint"><Icon name="shield" size={16} /><span>{t(shown.serverLink ? (cancellable ? "pairing-link-hint" : "pairing-link-hint-console") : cancellable ? "pairing-code-hint" : "pairing-code-hint-console")}</span></p>
    {#snippet actions()}
      {#if cancellable}<Button onclick={() => cancel(shown.id)}>{t(shown.serverLink ? "pairing-link-cancel" : "pairing-code-cancel")}</Button>{/if}
      <Button variant="primary" autofocus onclick={() => ondismiss(shown.id)}>{t("close")}</Button>
    {/snippet}
  </Dialog>
{/if}

<style>
  .body,
  .hint,
  .expires { margin: 0; }
  .body { color: var(--enz-text); }
  .code {
    margin: var(--enz-space-6) 0 var(--enz-space-2);
    font-size: 40px;
    line-height: 1.1;
    font-weight: var(--enz-weight-semibold);
    letter-spacing: 0.08em;
    font-variant-numeric: tabular-nums;
    text-align: center;
    color: var(--enz-text);
  }
  .expires { text-align: center; color: var(--enz-text-muted); font-size: var(--enz-text-footnote); margin-bottom: var(--enz-space-6); }
  .hint {
    display: flex;
    gap: var(--enz-space-3);
    align-items: flex-start;
    padding: var(--enz-space-4);
    border-radius: var(--enz-shape-row);
    background: var(--enz-surface);
    color: var(--enz-text);
    font-size: var(--enz-text-footnote);
  }
</style>
