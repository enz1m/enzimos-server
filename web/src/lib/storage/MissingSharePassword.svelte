<script lang="ts">
  // Sets a first share password right where someone is given access.
  import { api } from "../api/client";
  import { describe } from "../errors";
  import { t } from "../i18n";
  import { Button, TextField, showToast } from "../ui";

  let { name, needed, onchanged }: { name: string; /** The folder can't be shared with this person before. */ needed: boolean; onchanged: () => void } = $props();
  let open = $state(false);
  let password = $state("");
  let error = $state("");
  let busy = $state(false);
  const short = $derived(Array.from(password).length < 12);

  async function save() {
    busy = true;
    error = "";
    try {
      await api.setSharePassword(name, password);
      password = "";
      open = false;
      showToast("success", t("share-password-saved"));
      onchanged();
    } catch (e) {
      error = describe(e);
    } finally {
      busy = false;
    }
  }
</script>

{#if open}
  <div class="field" data-need={needed ? t("share-password-first") : undefined}><div class="set" data-form>
    <TextField label={t("share-password-for", { name })} type="password" autocomplete="new-password" bind:value={password}
      need={short && t("user-password-hint")} hint={t("user-password-hint")} error={error || undefined} />
    <div class="buttons">
      <Button disabled={busy} onclick={() => { open = false; password = error = ""; }}>{t("cancel")}</Button>
      <Button variant="primary" disabled={busy} invalid={short} onclick={save}>{t("share-password-save")}</Button>
    </div>
  </div></div>
{:else}
  <div class="missing">
    <small>{t("share-password-none-short")}</small>
    <Button need={needed ? t("share-password-first") : undefined} onclick={() => (open = true)}>{t("share-password-set-here")}</Button>
  </div>
{/if}

<style>
  .missing { display: flex; flex-wrap: wrap; align-items: center; justify-content: space-between; gap: var(--enz-space-3); padding-inline-start: calc(22px + var(--enz-space-5)); }
  small { font-size: var(--enz-text-footnote); color: var(--enz-text-muted); }
  .set { display: flex; flex-direction: column; gap: var(--enz-space-4); padding-inline-start: calc(22px + var(--enz-space-5)); }
  .buttons { display: flex; justify-content: flex-end; gap: var(--enz-space-4); }
</style>
