<script lang="ts">
  // The signed-in person's own account: sign-in password, two-step sign-in and share password.
  import { api } from "../api/client";
  import type { Account } from "../api/generated/Account";
  import type { TotpSetup } from "../api/generated/TotpSetup";
  import { describe } from "../errors";
  import { t } from "../i18n";
  import SharePassword from "../storage/SharePassword.svelte";
  import { Badge, Button, Dialog, Row, Section, TextField, showToast } from "../ui";

  let {
    account,
    onchanged,
    preview,
    titled = true,
  }: { account: Account; onchanged: () => void; preview?: "generated" | "change" | "off"; titled?: boolean } = $props();

  type Mode = { kind: "password" } | { kind: "totp-on"; setup: TotpSetup } | { kind: "totp-codes"; codes: string[] } | { kind: "totp-off" };
  let mode = $state<Mode | null>(null);
  let current = $state("");
  let next = $state("");
  let code = $state("");
  let error = $state("");
  let busy = $state(false);
  let open = $state(false);
  // Closing the dialog, by a button or Escape, forgets what was typed.
  $effect(() => {
    if (!open) {
      mode = null;
      current = next = code = error = "";
    }
  });

  function show(m: Mode) {
    mode = m;
    open = true;
  }

  function close() {
    open = false;
  }

  async function run(step: () => Promise<void>) {
    busy = true;
    error = "";
    try {
      await step();
    } catch (e) {
      error = describe(e);
    } finally {
      busy = false;
    }
  }

  const startTotp = () =>
    run(async () => {
      show({ kind: "totp-on", setup: await api.totpSetup() });
    });

  function confirm() {
    const m = mode;
    if (!m) return;
    run(async () => {
      if (m.kind === "password") {
        await api.changePassword(current, next);
        showToast("success", t("account-password-changed"));
        close();
      } else if (m.kind === "totp-on") {
        const reply = await api.totpEnable(code.trim());
        code = "";
        mode = { kind: "totp-codes", codes: reply.codes };
        onchanged();
      } else if (m.kind === "totp-off") {
        await api.totpDisable(code.trim(), account.localPassword === false ? undefined : current);
        showToast("success", t("account-totp-off-done"));
        close();
        onchanged();
      }
    });
  }

  const title = $derived(
    mode?.kind === "password"
      ? t("account-password-title")
      : mode?.kind === "totp-on"
        ? t("account-totp-on-title")
        : mode?.kind === "totp-codes"
          ? t("account-totp-codes-title")
          : t("account-totp-off-title"),
  );
  const valid = $derived(
    mode?.kind === "password"
      ? current.length > 0 && next.length >= 12
      : code.trim().length >= 6 &&
        (mode?.kind !== "totp-off" || account.localPassword === false || current.length > 0),
  );
</script>

<Section title={titled ? t("account-yours") : undefined}>
  <Row icon="user" title={account.name} subtitle={t("account-signed-in")}>
    {#snippet trailing()}<Badge tone={account.role === "admin" ? "accent" : "neutral"}>{t(`role-${account.role}`)}</Badge>{/snippet}
  </Row>
  <Row icon="lock" title={t("user-sign-in-password")} subtitle={t("account-password-hint")}>
    {#snippet trailing()}<Button onclick={() => show({ kind: "password" })}>{t("user-change")}</Button>{/snippet}
  </Row>
  <Row icon="shield-check" title={t("account-totp")} subtitle={t("account-totp-hint")}>
    {#snippet trailing()}
      {#if account.totpEnabled}
        <Badge tone="success">{t("account-totp-on-badge")}</Badge>
        <Button onclick={() => show({ kind: "totp-off" })}>{t("account-totp-turn-off")}</Button>
      {:else}
        <Badge>{t("account-totp-off-badge")}</Badge>
        <Button disabled={busy} onclick={startTotp}>{t("account-totp-turn-on")}</Button>
      {/if}
    {/snippet}
  </Row>
  <SharePassword name={account.name} has={account.sharePassword} self {onchanged} {preview} />
</Section>

<Dialog bind:open icon={mode?.kind === "password" ? "lock" : mode?.kind === "totp-codes" ? "key-round" : "shield-check"} {title} dismissible={mode?.kind !== "totp-codes"}>
  <div class="form">
    {#if mode?.kind === "password"}
      <TextField label={t("account-password-current")} type="password" autocomplete="current-password" need={!current} bind:value={current} />
      <TextField label={t("account-password-new")} type="password" autocomplete="new-password" need={next.length < 12 && t("user-password-hint")} bind:value={next} hint={t("user-password-hint")} />
      <p>{t("account-password-sessions")}</p>
    {:else if mode?.kind === "totp-on"}
      <p>{t("account-totp-scan")}</p>
      <img class="qr" src={`data:image/svg+xml;utf8,${encodeURIComponent(mode.setup.qrSvg)}`} alt={t("account-totp-qr")} width="184" height="184" />
      <p class="secret">{t("account-totp-manual")} <code>{mode.setup.secret}</code></p>
      <TextField label={t("account-totp-code")} autocomplete="one-time-code" bind:value={code} />
    {:else if mode?.kind === "totp-codes"}
      <p>{t("account-totp-codes-body")}</p>
      <ul class="codes">{#each mode.codes as c (c)}<li><code>{c}</code></li>{/each}</ul>
    {:else if mode?.kind === "totp-off"}
      <p>{t("account-totp-off-body")}</p>
      {#if account.localPassword !== false}
        <TextField label={t("account-password-current")} type="password" autocomplete="current-password" need={!current} bind:value={current} />
      {/if}
      <TextField label={t("login-code")} autocomplete="one-time-code" bind:value={code} />
    {/if}
    {#if error}<p class="error" role="alert">{error}</p>{/if}
  </div>
  {#snippet actions()}
    {#if mode?.kind === "totp-codes"}
      <Button variant="primary" autofocus onclick={close}>{t("account-totp-codes-saved")}</Button>
    {:else}
      <Button autofocus onclick={close}>{t("cancel")}</Button>
      <Button variant={mode?.kind === "totp-off" ? "destructive" : "primary"} disabled={busy} invalid={!valid} onclick={confirm}>
        {mode?.kind === "password" ? t("user-password-save") : mode?.kind === "totp-off" ? t("account-totp-turn-off") : t("account-totp-turn-on")}
      </Button>
    {/if}
  {/snippet}
</Dialog>

<style>
  .form { display: flex; flex-direction: column; gap: var(--enz-space-6); color: var(--enz-text); }
  p { margin: 0; color: var(--enz-text-muted); }
  .qr { align-self: center; border-radius: var(--enz-shape-field); image-rendering: pixelated; }
  .secret code, .codes code { font-family: var(--enz-font-mono); color: var(--enz-text); overflow-wrap: anywhere; }
  .codes { display: grid; grid-template-columns: repeat(2, 1fr); gap: var(--enz-space-3) var(--enz-space-8); margin: 0; padding: var(--enz-space-6); list-style: none; border-radius: var(--enz-shape-field); background: var(--enz-surface-alt); }
  .error { color: var(--enz-error); }
</style>
