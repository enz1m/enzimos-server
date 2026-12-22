<script lang="ts">
  import { untrack } from "svelte";
  // An account's share password: separate from the sign-in password,
  // generated (shown once) or chosen, changeable and removable.
  import { api } from "../api/client";
  import { describe } from "../errors";
  import { t } from "../i18n";
  import { Button, Dialog, Row, TextField, showToast } from "../ui";

  let {
    name,
    has,
    self = false,
    explain = true,
    showEmptySubtitle = true,
    onchanged,
    preview,
  }: {
    name: string;
    has: boolean;
    self?: boolean;
    /** Shows why share passwords are separate, under the row. */
    explain?: boolean;
    showEmptySubtitle?: boolean;
    onchanged: () => void;
    /** Opens a dialog at once, for screenshots. */
    preview?: "generated" | "change" | "off";
  } = $props();

  // A screenshot preview opens one dialog, once.
  const initial = untrack(() => preview);
  let generated = $state(initial === "generated" ? "k7mq-2xpa-hd9w-r4tz-nb3e-u8vc" : "");
  let showGenerated = $state(initial === "generated");
  let changing = $state(initial === "change");
  let choosing = $state(false);
  let turningOff = $state(initial === "off");
  let chosen = $state("");
  let error = $state("");
  let busy = $state(false);

  async function act(work: () => Promise<void>) {
    busy = true;
    error = "";
    try {
      await work();
      onchanged();
    } catch (e) {
      error = describe(e);
      showToast("error", t("share-password-failed"), error);
    } finally {
      busy = false;
    }
  }
  const generate = () =>
    act(async () => {
      generated = (await api.setSharePassword(name)).generated ?? "";
      changing = false;
      showGenerated = true;
    });
  const choose = () =>
    act(async () => {
      await api.setSharePassword(name, chosen);
      choosing = false;
      showToast("success", t("share-password-saved"));
    });
  const turnOff = () =>
    act(async () => {
      await api.clearSharePassword(name);
      turningOff = false;
      showToast("success", t("share-password-removed"));
    });
  function startChoosing() {
    chosen = "";
    error = "";
    changing = false;
    choosing = true;
  }
  async function copy() {
    try {
      await navigator.clipboard.writeText(generated);
      showToast("success", t("share-password-copied"));
    } catch {
      showToast("error", t("share-password-copy-failed"));
    }
  }
</script>

<Row icon="key-round" title={t("share-password")} subtitle={has ? t(self ? "share-password-set-self" : "share-password-set") : showEmptySubtitle ? t(self ? "share-password-none-self" : "share-password-none") : undefined}>
  {#snippet trailing()}
    {#if has}
      <Button disabled={busy} onclick={() => (turningOff = true)}>{t("share-password-turn-off")}</Button>
      <Button disabled={busy} onclick={() => (changing = true)}>{t("share-password-change")}</Button>
    {:else}
      <Button disabled={busy} onclick={startChoosing}>{t("share-password-choose")}</Button>
      <Button variant="primary" disabled={busy} onclick={generate}>{t("share-password-generate")}</Button>
    {/if}
  {/snippet}
</Row>
{#if explain}<p class="why">{t("share-password-why")}</p>{/if}

<Dialog bind:open={changing} title={t("share-password-change-title")}>
  <p class="body">{t("share-password-change-body")}</p>
  {#snippet actions()}
    <Button autofocus onclick={() => (changing = false)}>{t("cancel")}</Button>
    <Button onclick={startChoosing}>{t("share-password-choose")}</Button>
    <Button variant="primary" disabled={busy} onclick={generate}>{t("share-password-generate")}</Button>
  {/snippet}
</Dialog>

<Dialog bind:open={showGenerated} dismissible={false} title={t("share-password-generated-title")}>
  <div class="generated">
    <code>{generated}</code>
    <p>{t("share-password-generated-body", { name })}</p>
  </div>
  {#snippet actions()}
    <Button icon="copy" onclick={copy}>{t("share-password-copy")}</Button>
    <Button variant="primary" autofocus onclick={() => { generated = ""; showGenerated = false; }}>{t("share-password-done")}</Button>
  {/snippet}
</Dialog>

<Dialog bind:open={choosing} title={t("share-password-choose-title")}>
  <div class="form">
    <TextField label={t("share-password")} type="password" autocomplete="new-password" bind:value={chosen} hint={t("user-password-hint")} />
    {#if error}<p class="error" role="alert">{error}</p>{/if}
  </div>
  {#snippet actions()}
    <Button onclick={() => (choosing = false)}>{t("cancel")}</Button>
    <Button variant="primary" disabled={chosen.length < 12 || busy} onclick={choose}>{t("share-password-save")}</Button>
  {/snippet}
</Dialog>

<Dialog bind:open={turningOff} title={t("share-password-off-title", { name })}>
  <p class="body">{t("share-password-off-body")}</p>
  {#snippet actions()}
    <Button autofocus onclick={() => (turningOff = false)}>{t("cancel")}</Button>
    <Button variant="destructive" disabled={busy} onclick={turnOff}>{t("share-password-turn-off")}</Button>
  {/snippet}
</Dialog>

<style>
  .why { margin: 0; padding: 0 var(--enz-space-5) var(--enz-space-3) calc(var(--enz-space-5) * 2 + 24px); font-size: var(--enz-text-label); color: var(--enz-text-muted); }
  .body { margin: 0; }
  .generated { display: flex; flex-direction: column; gap: var(--enz-space-5); }
  code { display: block; padding: var(--enz-space-5); border-radius: var(--enz-shape-row); background: var(--enz-surface); color: var(--enz-text); font-size: var(--enz-text-title3); text-align: center; letter-spacing: 0.04em; user-select: all; overflow-wrap: anywhere; }
  .generated p { margin: 0; }
  .form { display: flex; flex-direction: column; gap: var(--enz-space-6); color: var(--enz-text); }
  .error { margin: 0; color: var(--enz-error); }
</style>
