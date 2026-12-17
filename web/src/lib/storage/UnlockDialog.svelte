<script lang="ts">
  // Asks for the Unraid passphrase of encrypted disks. The passphrase goes to
  // the server once and is cleared here; the server never stores it.
  import { describe } from "../errors";
  import { t } from "../i18n";
  import { Button, Dialog, TextField } from "../ui";

  let {
    open = $bindable(false),
    title,
    body,
    confirm,
    unlock,
    ondone,
  }: {
    open?: boolean;
    title: string;
    body: string;
    confirm: string;
    unlock: (passphrase: string) => Promise<unknown>;
    ondone?: () => void;
  } = $props();

  let passphrase = $state("");
  let error = $state("");
  let busy = $state(false);
  $effect(() => {
    if (open) {
      passphrase = "";
      error = "";
    }
  });

  async function submit(event?: Event) {
    event?.preventDefault();
    if (!passphrase || busy) return;
    busy = true;
    error = "";
    try {
      await unlock(passphrase);
      passphrase = "";
      open = false;
      ondone?.();
    } catch (e) {
      error = describe(e);
    } finally {
      busy = false;
    }
  }
</script>

<Dialog bind:open {title} dismissible={!busy}>
  <form class="form" onsubmit={submit}>
    <p class="intro">{body}</p>
    <TextField label={t("unlock-passphrase")} type="password" autocomplete="off" bind:value={passphrase} hint={t("unlock-passphrase-hint")} />
    {#if error}<p class="error" role="alert">{error}</p>{/if}
  </form>
  {#snippet actions()}
    <Button disabled={busy} onclick={() => (open = false)}>{t("cancel")}</Button>
    <Button variant="primary" disabled={!passphrase || busy} onclick={() => submit()}>
      {#if busy}<span class="spinner" aria-hidden="true"></span>{/if}{confirm}
    </Button>
  {/snippet}
</Dialog>

<style>
  .form { display: flex; flex-direction: column; gap: var(--enz-space-6); color: var(--enz-text); }
  .intro { margin: 0; color: var(--enz-text-muted); }
  .error { margin: 0; color: var(--enz-error); }
  .spinner {
    display: inline-block;
    width: 12px;
    height: 12px;
    margin-inline-end: var(--enz-space-2);
    border: 2px solid currentColor;
    border-right-color: transparent;
    border-radius: 50%;
    animation: spin 0.8s linear infinite;
  }
  @keyframes spin { to { transform: rotate(360deg); } }
</style>
