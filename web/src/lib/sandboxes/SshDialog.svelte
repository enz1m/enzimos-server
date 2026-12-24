<script lang="ts">
  // Lets a computer sign in to a sandbox: first its key, then what goes into
  // its two files for SSH.
  import type { Sandbox } from "../api/generated/Sandbox";
  import type { SandboxSsh } from "../api/generated/SandboxSsh";
  import { t } from "../i18n";
  import { Button, Dialog, IconButton, showToast, TextArea } from "../ui";
  import { source } from "./source";
  import { explain } from "./texts";

  let { open = $bindable(false), sandbox, adding, onchanged }: { open?: boolean; sandbox: Sandbox; adding: boolean; onchanged: () => void } = $props();

  let key = $state("");
  let told = $state<SandboxSsh | null>(null);
  let busy = $state(false);
  let error = $state("");

  let shown = false;
  $effect.pre(() => {
    if (open && !shown) {
      key = error = "";
      told = null;
      if (!adding) void run(tell);
    }
    shown = open;
  });

  const tell = async () => {
    told = await source.ssh(sandbox.id);
  };
  async function run(work: () => Promise<void>) {
    busy = true;
    error = "";
    try {
      await work();
    } catch (e) {
      error = explain(e);
    } finally {
      busy = false;
    }
  }
  const add = () =>
    run(async () => {
      // It can be kept although the sandbox didn't answer.
      await source.addKey(sandbox.id, key.trim()).finally(onchanged);
      await tell();
    });
  async function copy(text: string) {
    try {
      await navigator.clipboard.writeText(text);
      showToast("success", t("copied"));
    } catch {
      // The text stays selectable.
    }
  }
</script>

<Dialog bind:open size="lg" title={t("sandbox-ssh-title", { name: sandbox.name })} dismissible={!busy}>
  <div class="stack">
    {#if told}
      {#each [{ label: t("sandbox-ssh-config"), text: told.config }, { label: t("sandbox-ssh-known"), text: told.knownHosts }] as file (file.label)}
        <div class="file">
          <p>{file.label}</p>
          <IconButton icon="copy" label={t("copy")} onclick={() => copy(file.text)} />
          <pre>{file.text}</pre>
        </div>
      {/each}
      <p>{t("sandbox-ssh-then", { name: sandbox.name })}</p>
    {:else if adding}
      <TextArea label={t("sandbox-ssh-key")} hint={t("sandbox-ssh-key-hint")} placeholder="ssh-ed25519 AAAA…" bind:value={key} />
    {/if}
    {#if error}<p class="error" role="alert">{error}</p>{/if}
  </div>
  {#snippet actions()}
    {#if told || !adding}
      <Button variant="primary" onclick={() => (open = false)}>{t("done")}</Button>
    {:else}
      <Button disabled={busy} onclick={() => (open = false)}>{t("cancel")}</Button>
      <Button variant="primary" disabled={busy || !key.trim()} onclick={add}>{t("sandbox-ssh-add")}</Button>
    {/if}
  {/snippet}
</Dialog>

<style>
  .stack { display: grid; grid-template-columns: minmax(0, 1fr); gap: 16px; }
  p { margin: 0; }
  .file { display: grid; grid-template-columns: minmax(0, 1fr) auto; align-items: center; gap: 6px; }
  .file pre { grid-column: 1 / -1; margin: 0; padding: 10px 12px; overflow-x: auto; border-radius: var(--enz-shape-field); background: var(--enz-field); font: 12px/1.55 var(--enz-font-mono); user-select: text; }
  .error { color: var(--enz-tone-error-fg); }
</style>
