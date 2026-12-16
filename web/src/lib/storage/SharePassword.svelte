<script lang="ts">
  // An account's share password: separate from the sign-in password,
  // generated (shown once) or chosen, and removable.
  import { api } from "../api/client";
  import { describe } from "../errors";
  import { t } from "../i18n";
  import { Button, Dialog, Row, TextField, showToast } from "../ui";

  let { name, has, self = false, onchanged }: { name: string; has: boolean; self?: boolean; onchanged: () => void } = $props();

  let generated = $state("");
  let showGenerated = $state(false);
  let choosing = $state(false);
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
      showToast("success", t("share-password-removed"));
    });
  async function copy() {
    try {
      await navigator.clipboard.writeText(generated);
      showToast("success", t("share-password-copied"));
    } catch {
      showToast("error", t("share-password-copy-failed"));
    }
  }
</script>

<Row
  icon="key-round"
  title={t("share-password")}
  subtitle={has ? t(self ? "share-password-set-self" : "share-password-set") : t("share-password-none")}
>
  {#snippet trailing()}
    {#if has}<Button disabled={busy} onclick={turnOff}>{t("share-password-turn-off")}</Button>{/if}
    <Button disabled={busy} onclick={() => { chosen = ""; error = ""; choosing = true; }}>{t("share-password-choose")}</Button>
    <Button variant="primary" disabled={busy} onclick={generate}>{has ? t("share-password-new") : t("share-password-generate")}</Button>
  {/snippet}
</Row>
<p class="why">{t("share-password-why")}</p>

<Dialog bind:open={showGenerated} title={t("share-password-generated-title")}>
  <div class="generated">
    <code>{generated}</code>
    <p>{t("share-password-generated-body", { name })}</p>
  </div>
  {#snippet actions()}
    <Button icon="copy" onclick={copy}>{t("share-password-copy")}</Button>
    <Button variant="primary" onclick={() => { generated = ""; showGenerated = false; }}>{t("share-password-done")}</Button>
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

<style>
  .why { margin: 0; padding: 0 var(--enz-space-5) var(--enz-space-3) calc(var(--enz-space-5) * 2 + 24px); font-size: var(--enz-text-label); color: var(--enz-text-muted); }
  .generated { display: flex; flex-direction: column; gap: var(--enz-space-5); }
  code { display: block; padding: var(--enz-space-5); border-radius: var(--enz-shape-row); background: var(--enz-surface); color: var(--enz-text); font-size: var(--enz-text-title3); text-align: center; letter-spacing: 0.04em; user-select: all; overflow-wrap: anywhere; }
  .generated p { margin: 0; }
  .form { display: flex; flex-direction: column; gap: var(--enz-space-6); color: var(--enz-text); }
  .error { margin: 0; color: var(--enz-error); }
</style>
