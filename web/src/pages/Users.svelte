<script lang="ts">
  import { api } from "../lib/api/client";
  import type { Account } from "../lib/api/generated/Account";
  import { describe } from "../lib/errors";
  import { t } from "../lib/i18n";
  import SharePassword from "../lib/storage/SharePassword.svelte";
  import { Badge, Button, Dialog, PageHeader, Row, Section, Segmented, TextField, showToast } from "../lib/ui";

  let { accounts, me, onchanged, open: initiallyOpen }: { accounts: Account[]; me: string; onchanged: () => void; open?: string } = $props();

  const NAME = /^[a-z][a-z0-9_-]{0,31}$/;
  type Mode = { kind: "add" } | { kind: "user"; name: string } | { kind: "password"; name: string } | { kind: "remove"; name: string };
  let mode = $state<Mode>({ kind: "add" });
  let open = $state(false);
  let name = $state("");
  let password = $state("");
  let role = $state("member");
  let error = $state("");
  let busy = $state(false);

  function start(next: Mode) {
    mode = next;
    name = "";
    password = "";
    role = "member";
    error = "";
    open = true;
  }
  $effect(() => {
    if (initiallyOpen) start({ kind: "user", name: initiallyOpen });
  });
  const selected = $derived(mode.kind === "add" ? undefined : accounts.find((a) => a.name === (mode as { name: string }).name));
  const valid = $derived(mode.kind === "remove" || (password.length >= 12 && (mode.kind === "password" || NAME.test(name))));
  async function confirm() {
    busy = true;
    error = "";
    try {
      if (mode.kind === "add") {
        await api.createAccount(name, password, role as Account["role"]);
        showToast("success", t("user-added", { name }));
        open = false;
      } else if (mode.kind === "password") {
        await api.setAccountPassword(mode.name, password);
        showToast("success", t("user-password-set", { name: mode.name }));
        mode = { kind: "user", name: mode.name };
      } else if (mode.kind === "remove") {
        await api.removeAccount(mode.name);
        showToast("success", t("user-removed", { name: mode.name }));
        open = false;
      }
      onchanged();
    } catch (e) {
      error = describe(e);
    } finally {
      busy = false;
    }
  }
  const title = $derived(
    mode.kind === "add"
      ? t("users-add")
      : mode.kind === "user"
        ? mode.name
        : mode.kind === "password"
          ? t("user-password-title", { name: mode.name })
          : t("user-remove-title", { name: mode.name }),
  );
</script>

<PageHeader title={t("users-title")} description={t("users-description")}>
  {#snippet actions()}<Button variant="primary" size="lg" icon="user-plus" onclick={() => start({ kind: "add" })}>{t("users-add")}</Button>{/snippet}
</PageHeader>

<Section>
  {#each accounts as account (account.name)}
    <Row
      icon="user"
      title={account.name}
      subtitle={[account.name === me ? t("user-you") : "", account.sharePassword ? "" : t("share-password-none-short")].filter(Boolean).join(" · ") || undefined}
      onclick={() => start({ kind: "user", name: account.name })}
    >
      {#snippet trailing()}
        <Badge tone={account.role === "admin" ? "accent" : "neutral"}>{t(`role-${account.role}`)}</Badge>
      {/snippet}
    </Row>
  {/each}
</Section>

<Dialog bind:open {title} wide={mode.kind === "user"}>
  <div class="form">
    {#if mode.kind === "user" && selected}
      {@const who = selected.name}
      <div class="rows">
        <Row icon="lock" title={t("user-sign-in-password")} subtitle={t("user-sign-in-password-hint")}>
          {#snippet trailing()}<Button onclick={() => { password = ""; error = ""; mode = { kind: "password", name: who }; }}>{t("user-change")}</Button>{/snippet}
        </Row>
        <SharePassword name={who} has={selected.sharePassword} self={who === me} {onchanged} />
        {#if who !== me}
          <Row icon="trash-2" title={t("user-remove")} subtitle={t("user-remove-body")}>
            {#snippet trailing()}<Button variant="destructive" onclick={() => (mode = { kind: "remove", name: who })}>{t("user-remove")}</Button>{/snippet}
          </Row>
        {/if}
      </div>
    {:else if mode.kind === "remove"}
      <p>{t("user-remove-body")}</p>
    {:else if mode.kind === "add" || mode.kind === "password"}
      {#if mode.kind === "add"}
        <TextField label={t("user-name")} bind:value={name} autocomplete="off" hint={t("name-hint")} error={name && !NAME.test(name) ? t("name-invalid") : undefined} />
        <div class="line">
          <span>{t("user-role")}</span>
          <Segmented label={t("user-role")} bind:value={role} options={[{ value: "member", label: t("role-member") }, { value: "admin", label: t("role-admin") }]} />
        </div>
      {/if}
      <TextField label={t("user-sign-in-password")} type="password" autocomplete="new-password" bind:value={password} hint={t("user-password-hint")} />
    {/if}
    {#if error}<p class="error" role="alert">{error}</p>{/if}
  </div>
  {#snippet actions()}
    {#if mode.kind === "user"}
      <Button autofocus onclick={() => (open = false)}>{t("close")}</Button>
    {:else}
      {@const back = mode.kind === "add" ? undefined : mode.name}
      <Button autofocus onclick={() => (back ? (mode = { kind: "user", name: back }) : (open = false))}>{back ? t("change-back") : t("cancel")}</Button>
      <Button variant={mode.kind === "remove" ? "destructive" : "primary"} disabled={!valid || busy} onclick={confirm}>
        {mode.kind === "add" ? t("users-add") : mode.kind === "password" ? t("user-password-save") : t("user-remove")}
      </Button>
    {/if}
  {/snippet}
</Dialog>

<style>
  .form { display: flex; flex-direction: column; gap: var(--enz-space-6); color: var(--enz-text); }
  .rows { margin: 0 calc(var(--enz-space-5) * -1); }
  .line { display: flex; align-items: center; justify-content: space-between; gap: var(--enz-space-6); }
  p { margin: 0; color: var(--enz-text-muted); }
  .error { color: var(--enz-error); }
</style>
