<script lang="ts">
  import { api } from "../api/client";
  import type { BootSecurity } from "../api/generated/BootSecurity";
  import { describe } from "../errors";
  import { t } from "../i18n";
  import RecoveryKey from "./RecoveryKey.svelte";
  import { Badge, Button, Dialog, Row, Section, TextField, showToast } from "../ui";

  let {
    boot,
    bind = api.bindTpm,
    onchanged = () => {},
  }: { boot: BootSecurity; bind?: (recoveryKey: string) => Promise<void>; onchanged?: () => void } = $props();
  type Tone = "success" | "warning" | "neutral";
  type State = { tone: Tone; badge: string; text: string };

  const secure: State = $derived(
    boot.secureBoot === true
      ? { tone: "success", badge: t("boot-on"), text: t("boot-secure-on") }
      : boot.secureBoot === false
        ? { tone: "warning", badge: t("boot-off"), text: t("boot-secure-off") }
        : { tone: "neutral", badge: t("boot-unavailable"), text: t("boot-secure-unavailable") },
  );
  const locked: State = $derived(
    boot.lockdown && boot.lockdown !== "none"
      ? { tone: "success", badge: t("boot-on"), text: t("boot-lockdown-on") }
      : { tone: "warning", badge: t("boot-off"), text: t("boot-lockdown-off") },
  );
  const disk: State = $derived(
    boot.encryption
      ? { tone: "success", badge: t("boot-encrypted"), text: t("boot-disk-encrypted") }
      : { tone: "neutral", badge: t("boot-not-encrypted"), text: t("boot-disk-plain") },
  );
  const unlock: State | null = $derived.by(() => {
    if (!boot.encryption) return null;
    if (boot.passphrase && (!boot.tpm || boot.tpmUnlock === "none")) return { tone: "neutral", badge: t("disk-passphrase"), text: t("disk-manual") };
    switch (boot.tpmUnlock) {
      case "sealed":
        return { tone: "success", badge: t("boot-unlock-automatic"), text: t("boot-unlock-sealed") };
      case "first-start":
        return { tone: "neutral", badge: t("boot-unlock-setting-up"), text: t("boot-unlock-first-start") };
      case "custom":
        return { tone: "neutral", badge: t("boot-unlock-automatic"), text: t("boot-unlock-custom") };
      default:
        return boot.tpm
          ? { tone: "warning", badge: t("boot-unlock-recovery"), text: t("boot-unlock-none") }
          : { tone: "neutral", badge: t("boot-unlock-recovery"), text: t("boot-unlock-no-tpm") };
    }
  });
  const canBind = $derived(!!boot.encryption && boot.tpm === true && boot.tpmUnlock !== "first-start");
  const fingerprint = $derived(boot.ownerCertificateSha1?.split(":") ?? []);

  let binding = $state(false);
  let recoveryKey = $state("");
  let error = $state("");
  let busy = $state(false);
  function open() {
    recoveryKey = "";
    error = "";
    binding = true;
  }
  async function confirm() {
    busy = true;
    error = "";
    try {
      await bind(recoveryKey.trim());
      binding = false;
      showToast("success", t("boot-rebind-done"));
      onchanged();
    } catch (e) {
      error = describe(e);
    } finally {
      recoveryKey = "";
      busy = false;
    }
  }
</script>

<Section title={t("boot-title")}>
  <Row icon="shield" title={t("boot-secure")} subtitle={secure.text}>
    {#snippet trailing()}<Badge tone={secure.tone}>{secure.badge}</Badge>{/snippet}
  </Row>
  <Row icon="lock" title={t("boot-lockdown")} subtitle={locked.text}>
    {#snippet trailing()}<Badge tone={locked.tone}>{locked.badge}</Badge>{/snippet}
  </Row>
  <Row icon="hard-drive" title={t("boot-disk")} subtitle={disk.text}>
    {#snippet trailing()}<Badge tone={disk.tone}>{disk.badge}</Badge>{/snippet}
  </Row>
  {#if unlock}
    <Row icon="key-round" title={t("boot-unlock")} subtitle={unlock.text}>
      {#snippet trailing()}<Badge tone={unlock.tone}>{unlock.badge}</Badge>{/snippet}
    </Row>
  {/if}
  {#if boot.encryption}<RecoveryKey {boot} {onchanged} />{/if}
  {#if canBind}
    <Row icon="refresh-cw" title={t("boot-rebind")} subtitle={t("boot-rebind-hint")}>
      {#snippet trailing()}<Button onclick={open}>{t("boot-rebind-button")}</Button>{/snippet}
    </Row>
  {/if}
  {#if boot.secureBoot === false}
    <div class="steps">
      <h3>{t("boot-enable-title")}</h3>
      {#if boot.encryption && boot.tpm}<p class="note">{t("boot-enable-note")}</p>{/if}
      <ol>
        <li>{t("boot-enable-firmware")}</li>
        <li>{t("boot-enable-mok")}</li>
        {#if fingerprint.length}
          <li>
            {t("boot-enable-fingerprint")}
            <code>{#each fingerprint as pair, i}{pair}{#if i < fingerprint.length - 1}:<wbr />{/if}{/each}</code>
          </li>
        {/if}
        <li>{t("boot-enable-reboot")}</li>
      </ol>
    </div>
  {/if}
</Section>

<Dialog bind:open={binding} icon="shield" title={t("boot-rebind-title")}>
  <div class="form">
    <p>{t("boot-rebind-body")}</p>
    <TextField label={t("boot-recovery-key")} autocomplete="off" bind:value={recoveryKey} />
    {#if error}<p class="error" role="alert">{error}</p>{/if}
  </div>
  {#snippet actions()}
    <Button onclick={() => (binding = false)}>{t("cancel")}</Button>
    <Button variant="primary" disabled={busy} invalid={!recoveryKey.trim()} onclick={confirm}>{t("boot-rebind-confirm")}</Button>
  {/snippet}
</Dialog>

<style>
  .steps {
    display: flex;
    flex-direction: column;
    gap: var(--enz-space-3);
    margin-top: var(--enz-space-3);
    padding: var(--enz-space-5) var(--enz-space-5) var(--enz-space-4);
    border-top: var(--enz-stroke-hairline) solid var(--enz-border);
  }
  h3 { margin: 0; font-size: var(--enz-text-body); font-weight: var(--enz-weight-semibold); }
  .note {
    margin: 0;
    padding: var(--enz-space-4) var(--enz-space-5);
    border-radius: var(--enz-shape-row);
    background: var(--enz-warning-soft);
    color: var(--enz-text);
  }
  ol { margin: 0; padding-inline-start: var(--enz-space-8); display: flex; flex-direction: column; gap: var(--enz-space-2); color: var(--enz-text-muted); }
  code { display: block; margin-top: var(--enz-space-1); font-size: var(--enz-text-body); color: var(--enz-text); }
  .form { display: flex; flex-direction: column; gap: var(--enz-space-6); color: var(--enz-text); }
  .form p { margin: 0; }
  .error { color: var(--enz-error); }
</style>
