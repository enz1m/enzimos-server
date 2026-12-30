<script lang="ts">
  import { validPassphrase } from "../diskPassphrase";
  import { api, ApiFailure } from "../api/client";
  import type { BootSecurity } from "../api/generated/BootSecurity";
  import { describe } from "../errors";
  import { t } from "../i18n";
  import { Button, Dialog, Row, TextField, showToast } from "../ui";

  let { boot, onchanged = () => {} }: { boot: BootSecurity; onchanged?: () => void } = $props();

  const date = (seconds: number) => new Intl.DateTimeFormat(undefined, { dateStyle: "medium" }).format(seconds * 1000);
  const about = $derived.by(() => {
    if (!boot.recoveryKey) return t("disk-key-none");
    const made = boot.recoveryKeyMade ? t("disk-key-made", { when: date(boot.recoveryKeyMade) }) : "";
    const checked = boot.recoveryKeyChecked ? t("disk-key-checked", { when: date(boot.recoveryKeyChecked) }) : t("disk-key-unchecked");
    return [boot.tpm ? t("disk-key-about") : "", made, checked].filter(Boolean).join(" ");
  });

  let step = $state<"" | "check" | "right" | "new" | "show" | "passphrase">("");
  const checking = $derived(step === "check" || step === "right");
  const passTitle = $derived(t(boot.passphrase ? "disk-change" : "disk-set"));
  let passphrase = $state("");
  const valid = $derived(validPassphrase(passphrase, boot.unavailable ?? ""));
  let confirmation = $state("");
  let typed = $state("");
  let password = $state("");
  let key = $state("");
  let last = $state("");
  let error = $state("");
  let busy = $state(false);
  /** The TPM doesn't open the disk, so a new key needs the current one. */
  let needsKey = $state(false);

  function go(next: typeof step) {
    passphrase = confirmation = typed = password = key = last = error = "";
    step = next;
  }
  function leave(...from: (typeof step)[]) {
    if (from.includes(step)) go("");
  }
  function make() {
    needsKey = !boot.tpmUnlock || boot.tpmUnlock === "none";
    go("new");
  }
  async function run(action: () => Promise<void>) {
    busy = true;
    error = "";
    try {
      await action();
    } catch (e) {
      if (e instanceof ApiFailure && e.code === "recovery-key-needed") needsKey = true;
      if (e instanceof ApiFailure && e.code === "old-key-kept") onchanged();
      error = describe(e);
    } finally {
      busy = false;
    }
  }
  const savePassphrase = () =>
    run(async () => {
      await api.setDiskPassphrase(password, typed, passphrase, confirmation);
      go("");
      showToast("success", t("disk-saved"));
      onchanged();
    });
  const check = () =>
    run(async () => {
      await api.checkRecoveryKey(typed);
      go("right");
      onchanged();
    });
  const prepare = () =>
    run(async () => {
      const made = await api.prepareRecoveryKey(password, typed);
      go("show");
      key = made.recoveryKey;
    });
  const replace = () =>
    run(async () => {
      await api.replaceRecoveryKey(last);
      go("");
      showToast("success", t("disk-key-replaced"));
      onchanged();
    });

  const sheet = () => `${t("disk-key-sheet", { server: location.hostname })}\n\n${key}\n`;
  function print() {
    const frame = document.createElement("iframe");
    frame.hidden = true;
    document.body.append(frame);
    const page = frame.contentDocument!.body.appendChild(frame.contentDocument!.createElement("pre"));
    page.style.font = "14pt monospace";
    page.style.whiteSpace = "pre-wrap";
    page.textContent = sheet();
    frame.contentWindow!.onafterprint = () => frame.remove();
    frame.contentWindow!.print();
  }
  function download() {
    const link = document.createElement("a");
    link.href = URL.createObjectURL(new Blob([sheet()], { type: "text/plain" }));
    link.download = `${location.hostname}-recovery-key.txt`;
    link.click();
    URL.revokeObjectURL(link.href);
  }
</script>

{#if boot.tpm === false && boot.recoveryKey}
  <Row icon="key-round" title={t("disk-passphrase")}>
    {#snippet trailing()}<Button onclick={() => go("passphrase")}>{passTitle}</Button>{/snippet}
  </Row>
  <Dialog bind:open={() => step === "passphrase", (open) => open || leave("passphrase")} icon="key-round" title={passTitle}>
    <div class="form">
      <p>{t("disk-manual")}</p>
      <p>{t("disk-rule")}{boot.unavailable ? " " + t("disk-unavailable", { symbols: boot.unavailable }) : ""}</p>
      <TextField label={t("disk-key-current")} type="password" autocomplete="off" bind:value={typed} />
      <TextField label={t("disk-passphrase")} type="password" autocomplete="new-password" bind:value={passphrase} error={passphrase && !valid ? t("disk-rule") : undefined} />
      <TextField label={t("disk-confirm")} type="password" autocomplete="new-password" bind:value={confirmation}
        error={confirmation && passphrase !== confirmation ? t("disk-mismatch") : undefined} />
      <TextField label={t("disk-key-password")} type="password" autocomplete="current-password" bind:value={password} error={error || undefined} />
    </div>
    {#snippet actions()}
      <Button onclick={() => go("")}>{t("cancel")}</Button>
      <Button variant="primary" disabled={busy} invalid={!typed.trim() || !password || !valid || passphrase !== confirmation} onclick={savePassphrase}>{passTitle}</Button>
    {/snippet}
  </Dialog>
{/if}

<Row icon="file-lock" title={t("boot-recovery-key")} subtitle={about}>
  {#snippet trailing()}
    {#if boot.recoveryKey}<Button onclick={() => go("check")}>{t("disk-key-check-button")}</Button>
    {:else}<Button onclick={make}>{t("disk-key-make-button")}</Button>{/if}
  {/snippet}
</Row>

<Dialog bind:open={() => checking, (open) => open || leave("check", "right")} icon="file-lock" title={t("disk-key-check-title")}>
  <div class="form">
    {#if step === "right"}
      <p class="good" role="status">{t("disk-key-right")}</p>
    {:else}
      <p>{t("disk-key-check-body")}</p>
      <TextField label={t("boot-recovery-key")} autocomplete="off" autofocus bind:value={typed} hint={t("disk-key-hint")} error={error || undefined} />
      <div class="lost"><Button variant="ghost" onclick={make}>{t("disk-key-lost")}</Button></div>
    {/if}
  </div>
  {#snippet actions()}
    {#if step === "right"}
      <Button variant="primary" onclick={() => go("")}>{t("done")}</Button>
    {:else}
      <Button onclick={() => go("")}>{t("cancel")}</Button>
      <Button variant="primary" disabled={busy} invalid={!typed.trim()} onclick={check}>{t("disk-key-check")}</Button>
    {/if}
  {/snippet}
</Dialog>

<Dialog bind:open={() => step === "new", (open) => open || leave("new")} icon="file-lock" title={t("disk-key-new-title")}>
  <div class="form">
    <p>{t("disk-key-new-body")}</p>
    <p>{t(needsKey ? "disk-key-new-current" : "disk-key-new-tpm")}</p>
    {#if needsKey}<TextField label={t("disk-key-current")} autocomplete="off" bind:value={typed} />{/if}
    <TextField label={t("disk-key-password")} type="password" autocomplete="current-password" autofocus bind:value={password} error={error || undefined} />
  </div>
  {#snippet actions()}
    <Button onclick={() => go("")}>{t("cancel")}</Button>
    <Button variant="primary" disabled={busy} invalid={!password || (needsKey && !typed.trim())} onclick={prepare}>{t("disk-key-show")}</Button>
  {/snippet}
</Dialog>

<Dialog bind:open={() => step === "show", (open) => open || leave("show")} wide dismissible={false} title={t("disk-key-save-title")}>
  <div class="form">
    <p class="warn">{t("disk-key-save-body")}</p>
    <div class="keybox"><code>{key}</code></div>
    <div class="ways">
      <Button variant="ghost" icon="file-text" onclick={print}>{t("disk-key-print")}</Button>
      <Button variant="ghost" icon="download" onclick={download}>{t("pool-recovery-download")}</Button>
    </div>
    <TextField label={t("disk-key-last")} autocomplete="off" bind:value={last} hint={boot.recoveryKey ? t("disk-key-last-hint") : undefined} error={error || undefined} />
  </div>
  {#snippet actions()}
    <Button onclick={() => go("")}>{t("cancel")}</Button>
    <Button variant="primary" disabled={busy || (!!boot.recoveryKey && !last.trim())} invalid={!last.trim()} onclick={replace}>{t(boot.recoveryKey ? "disk-key-replace" : "disk-key-use")}</Button>
  {/snippet}
</Dialog>

<style>
  .form { display: flex; flex-direction: column; gap: var(--enz-space-6); color: var(--enz-text); }
  .form p { margin: 0; }
  .form .good { padding: var(--enz-space-3) var(--enz-space-4); border-radius: var(--enz-shape-row); background: var(--enz-success-soft); color: var(--enz-tone-success-fg); }
  .form .warn { padding: var(--enz-space-3) var(--enz-space-4); border-radius: var(--enz-shape-row); background: var(--enz-warning-soft); }
  .lost { margin-inline-start: calc(-1 * var(--enz-space-4)); }
  .keybox { padding: var(--enz-space-4); border: var(--enz-stroke-hairline) solid var(--enz-border); border-radius: var(--enz-shape-row); background: var(--enz-surface); text-align: center; }
  .keybox code { font-size: 1.15rem; }
  .ways { display: flex; gap: var(--enz-space-3); }
</style>
