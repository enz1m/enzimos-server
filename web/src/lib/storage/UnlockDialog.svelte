<script lang="ts">
  import { validate as validateForm } from "../ui/validation";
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
    label,
    hint,
    keyFile = false,
    newPassphrase = false,
    icon = "lock-open",
    validate,
    unlock,
    ondone,
  }: {
    open?: boolean;
    title: string;
    body: string;
    confirm: string;
    label?: string;
    hint?: string;
    /** Offer to read the secret from a key file (TrueNAS's exported key). */
    keyFile?: boolean;
    /** Checks the secret first; returns what is wrong with it, or null. */
    /** Ask for a new passphrase too. */
    newPassphrase?: boolean;
    icon?: string;
    validate?: (secret: string) => string | null;
    unlock: (passphrase: string, next: string) => Promise<unknown>;
    ondone?: () => void;
  } = $props();

  let passphrase = $state("");
  let next = $state("");
  let again = $state("");
  const short = $derived(newPassphrase && next.length < 8);
  const differs = $derived(newPassphrase && next !== again);
  const incomplete = $derived(!passphrase || short || differs);
  let error = $state("");
  let busy = $state(false);
  $effect(() => {
    if (open) {
      passphrase = next = again = "";
      error = "";
    }
  });

  let fileName = $state("");
  let fileInput = $state<HTMLInputElement>();
  async function chooseFile(event: Event) {
    const file = (event.currentTarget as HTMLInputElement).files?.[0];
    if (!file || file.size > 64 * 1024) return;
    passphrase = (await file.text()).trim();
    fileName = file.name;
  }

  async function submit(event?: Event) {
    event?.preventDefault();
    if (incomplete || busy) return;
    const problem = validate?.(passphrase);
    if (problem) {
      error = problem;
      return;
    }
    busy = true;
    error = "";
    try {
      await unlock(passphrase, next);
      passphrase = next = again = "";
      open = false;
      ondone?.();
    } catch (e) {
      error = describe(e);
    } finally {
      busy = false;
    }
  }
</script>

<Dialog bind:open {icon} {title} dismissible={!busy}>
  <form use:validateForm={() => incomplete} class="form" onsubmit={submit}>
    <p class="intro">{body}</p>
    {#if keyFile}
      <input type="file" hidden bind:this={fileInput} accept=".json,.txt,application/json,text/plain" onchange={chooseFile} />
      <div class="file"><Button icon="key-round" onclick={() => fileInput?.click()}>{t("unlock-key-file")}</Button></div>
    {/if}
    <TextField
      label={label ?? t("unlock-passphrase")}
      type={keyFile ? "text" : "password"}
      autocomplete="off"
      bind:value={passphrase}
      hint={fileName ? t("unlock-key-file-chosen", { name: fileName }) : (hint ?? t("unlock-passphrase-hint"))}
    />
    {#if newPassphrase}
      <TextField label={t("pool-passphrase-field")} type="password" need={short && t("pool-passphrase-length")} autocomplete="new-password" maxlength={128} bind:value={next} hint={t("pool-passphrase-length")} />
      <TextField label={t("config-backup-confirm")} type="password" need={(!again || differs) && t("config-backup-differ")} autocomplete="new-password" maxlength={128} bind:value={again} />
    {/if}
    {#if error}<p class="error" role="alert">{error}</p>{/if}
  </form>
  {#snippet actions()}
    <Button disabled={busy} onclick={() => (open = false)}>{t("cancel")}</Button>
    <Button variant="primary" disabled={busy} invalid={incomplete} onclick={() => submit()}>
      {#if busy}<span class="spinner" aria-hidden="true"></span>{/if}{confirm}
    </Button>
  {/snippet}
</Dialog>

<style>
  .form { display: flex; flex-direction: column; gap: var(--enz-space-6); color: var(--enz-text); }
  .intro { margin: 0; color: var(--enz-text-muted); }
  .error { margin: 0; color: var(--enz-error); }
  .file { align-self: flex-start; }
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
