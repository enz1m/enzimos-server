<script lang="ts">
  import { missingCharacters, validPassphrase } from "../../lib/diskPassphrase";
  import Button from "../../lib/ui/Button.svelte";
  import Switch from "../../lib/ui/Switch.svelte";
  import TextField from "../../lib/ui/TextField.svelte";
  import Choices from "../Choices.svelte";
  import Frame from "../Frame.svelte";
  import { installer } from "../installer.svelte";

  let { tpm }: { tpm: boolean } = $props();
  const { t } = installer;
  const disk = $derived(installer.protection);
  const draft = $derived(installer.draft!);
  const excluded = $derived(installer.state?.keyboards.find((k) => k.id === draft.keyboard)?.unavailable ?? "");
  const valid = $derived(validPassphrase(disk.passphrase, excluded));
  const missing = $derived(missingCharacters(disk.passphrase, excluded));
  const rule = $derived(t("disk-rule") + (excluded ? " " + t("disk-unavailable", { symbols: excluded }) : ""));
  const options = [
    { value: "plain", title: "disk-plain", about: "disk-plain-about" },
    { value: "typed", title: "disk-typed", about: "disk-typed-about" },
  ];
  let problem = $state("");
  let saving = $state(false);
  let shown = $state(false);
  async function save() {
    disk.passphrase = disk.confirmation = "";
    shown = false;
    saving = true;
    const error = await installer.tell("draft", draft);
    problem = error ? installer.text(error) : "";
    saving = false;
  }
  function choose(value: string) {
    if (saving || draft.encrypted === (value === "typed")) return;
    draft.encrypted = value === "typed";
    void save();
  }
  const manual = $derived(draft.encrypted && !tpm);
  const mismatch = $derived(disk.passphrase !== disk.confirmation);
</script>

<Frame title={t("review-key")} step={4}>
  {#if tpm}
    <div class="choice">
      <strong>{t("disk-encrypt")}</strong>
      <Switch label={t("disk-encrypt")} bind:checked={draft.encrypted} disabled={saving} onchange={save} />
    </div>
    <p>{t(draft.encrypted ? "review-key-tpm" : "disk-risk")}</p>
  {:else}
    <Choices {options} label={t("review-key")} bind:value={() => (draft.encrypted ? "typed" : "plain"), choose}>
      {#snippet item(option)}
        <span class="option"><strong>{t(option.title)}</strong><span class="about">{t(option.about)}</span></span>
      {/snippet}
    </Choices>
  {/if}
  {#if problem}<p role="alert">{problem}</p>{/if}
  {#if manual}
    <div class="secret">
      <TextField label={t("disk-passphrase")} type={shown ? "text" : "password"} autocomplete="new-password" bind:value={disk.passphrase}
        hint={missing ? t("disk-missing", { count: missing }) : valid ? undefined : rule}
        error={disk.passphrase && !missing && !valid ? rule : undefined} />
      <button type="button" class="show" aria-pressed={shown} onclick={() => (shown = !shown)}>{t(shown ? "disk-hide" : "disk-show")}</button>
    </div>
    <TextField label={t("disk-confirm")} type={shown ? "text" : "password"} autocomplete="new-password" bind:value={disk.confirmation}
      error={disk.confirmation && mismatch ? t("problem-passphrase") : undefined} />
  {/if}
  {#snippet buttons()}
    <Button size="lg" disabled={saving} onclick={() => installer.go("server")}>{t("back")}</Button>
    <Button variant="primary" size="lg" disabled={saving || (manual && (!valid || mismatch))} onclick={() => installer.go("review")}>{t("next")}</Button>
  {/snippet}
</Frame>

<style>
  .choice { display: flex; align-items: center; justify-content: space-between; gap: var(--enz-space-5); }
  .option { display: flex; flex-direction: column; gap: var(--enz-space-2); }
  .about { color: var(--enz-text-muted); }
  .secret { position: relative; }
  .show { position: absolute; top: 0; inset-inline-end: 0; padding: 0; border: 0; background: none; color: var(--enz-accent); font: inherit; font-size: var(--enz-text-footnote); cursor: pointer; }
  p { margin: 0; color: var(--enz-text-muted); }
</style>
