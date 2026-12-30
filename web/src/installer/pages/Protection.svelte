<script lang="ts">
  import { validPassphrase } from "../../lib/diskPassphrase";
  import Button from "../../lib/ui/Button.svelte";
  import Switch from "../../lib/ui/Switch.svelte";
  import TextField from "../../lib/ui/TextField.svelte";
  import Frame from "../Frame.svelte";
  import { installer } from "../installer.svelte";

  let { tpm }: { tpm: boolean } = $props();
  const { t } = installer;
  const disk = $derived(installer.protection);
  const draft = $derived(installer.draft!);
  const excluded = $derived(installer.state?.keyboards.find((k) => k.id === draft.keyboard)?.unavailable ?? "");
  const valid = $derived(validPassphrase(disk.passphrase, excluded));
  let problem = $state("");
  let saving = $state(false);
  async function save() {
    disk.passphrase = disk.confirmation = "";
    saving = true;
    const error = await installer.tell("draft", draft);
    problem = error ? installer.text(error) : "";
    saving = false;
  }
  const manual = $derived(draft.encrypted && !tpm);
  const mismatch = $derived(disk.passphrase !== disk.confirmation);
</script>

<Frame title={t("review-key")} step={4}>
  <div class="choice">
    <strong>{t("disk-encrypt")}</strong>
    <Switch label={t("disk-encrypt")} bind:checked={draft.encrypted} disabled={saving} onchange={save} />
  </div>
  <p>{t(!draft.encrypted ? "disk-risk" : tpm ? "review-key-tpm" : "review-key-typed")}</p>
  {#if problem}<p role="alert">{problem}</p>{/if}
  {#if manual}
    <p>{t("disk-rule")}{excluded ? " " + t("disk-unavailable", { symbols: excluded }) : ""}</p>
    <TextField label={t("disk-passphrase")} type="password" autocomplete="new-password" bind:value={disk.passphrase} error={disk.passphrase && !valid ? t("disk-rule") : undefined} />
    <TextField label={t("disk-confirm")} type="password" autocomplete="new-password" bind:value={disk.confirmation}
      error={disk.confirmation && mismatch ? t("problem-passphrase") : undefined} />
  {/if}
  {#snippet buttons()}
    <Button size="lg" disabled={saving} onclick={() => installer.go("server")}>{t("back")}</Button>
    <Button variant="primary" size="lg" disabled={saving || (manual && (!valid || mismatch))} onclick={() => installer.go("review")}>{t("next")}</Button>
  {/snippet}
</Frame>

<style>
  .choice { display: flex; align-items: center; justify-content: space-between; gap: var(--enz-space-5); }
  p { margin: 0; color: var(--enz-text-muted); }
</style>
