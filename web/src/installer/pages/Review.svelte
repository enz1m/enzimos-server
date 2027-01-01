<script lang="ts">
  import Icon from "../../lib/ui/Icon.svelte";
  import Button from "../../lib/ui/Button.svelte";
  import TextField from "../../lib/ui/TextField.svelte";
  import Frame from "../Frame.svelte";
  import { installer, type Draft, type State } from "../installer.svelte";
  import type { Text } from "../texts";

  let { state: now, draft }: { state: State; draft: Draft } = $props();
  const { t, text } = installer;
  const disk = $derived(now.disks.find((d) => d.id === draft.disk && !d.refused));
  const others = $derived(now.disks.filter((d) => d !== disk));
  // A pool that loses this disk isn't left as it was.
  const untouched = $derived(others.filter((d) => !d.pools.some((id) => disk?.pools.includes(id))));
  const word = $derived(disk?.erase?.args.find(([name]) => name === "word")?.[1] ?? "");
  let typed = $state("");
  let pool = $state(false);
  let problem = $state<Text | null>(null);
  let busy = $state(false);
  let space = $state(false);
  // A help only: the server decides whether the word is right.
  const plain = (value: string) => value.replace(/\s/g, "").toLowerCase();
  const matches = $derived(!disk?.erase || plain(typed) === plain(word) || (!!disk.serial && plain(typed) === plain(disk.serial)));
  const ready = $derived(matches && (!disk?.pools.length || pool));

  async function install() {
    if (busy || !ready) return;
    busy = true;
    problem = await installer.tell("install", { disk: disk?.id, seen: disk?.seen, erase: typed, erasePool: pool, protection: { encrypted: draft.encrypted, ...installer.protection } });
    busy = false;
  }
  // Enter never erases a disk: it is pressed too easily.
  function enter(event: KeyboardEvent) {
    if (event.key !== "Enter" || !disk?.erase) return;
    event.preventDefault();
    space = true;
  }
</script>

<Frame title={t("review-title")} step={5}>
  {#if disk}
    {#if disk.erase}
      <div class="erase">
        <h2><Icon name="triangle-alert" size={18} />{t("erase-title")}</h2>
        <p>{disk.holds.key === "holds-installer" ? t("erase-installer") : t("erase-on-disk", { holds: text(disk.holds) })}</p>
        <p>{t("erase-body")}</p>
        {#if disk.pools.length}
          <p class="strong">{t("review-pool")}</p>
          <label class="tick"><input type="checkbox" bind:checked={pool} />{t("review-pool-tick")}</label>
        {:else if disk.locked}
          <p class="strong">{t("review-locked")}</p>
        {/if}
        <TextField label={text(disk.erase)} bind:value={typed} autocomplete="off" error={typed.length >= word.length && !matches ? t("erase-wrong", { word }) : undefined} />
      </div>
    {:else}
      <p class="empty"><Icon name="circle-check" size={16} />{t("review-empty")}</p>
    {/if}
    {#if disk.kind.key === "disk-kind-usb"}
      <p>{t("review-usb")}</p>
    {/if}
    {#if others.some((d) => d.holds.key === "holds-smart-pool")}
      <p class="problem">{t("review-smart-pool")}</p>
    {/if}
    <dl>
      <div>
        <dt>{t("review-disk")}</dt>
        <dd>
          {disk.model || disk.name} · {disk.size}
          <small>{disk.serial ? t("disk-serial", { serial: disk.serial }) : t("disk-serial-none")}</small>
          <small>{t("review-start-from")}</small>
        </dd>
      </div>
      <div><dt>{t("review-name")}</dt><dd>{draft.hostname}</dd></div>
      <div><dt>{t("network")}</dt><dd>{draft.network.mode === "fixed" ? draft.network.address : t("network-auto")}</dd></div>
      <div><dt>{t("review-keyboard")}</dt><dd>{now.keyboards.find((k) => k.id === draft.keyboard)?.name}</dd></div>
      <div><dt>{t("review-key")}</dt><dd>{!draft.encrypted ? t("disk-risk") : now.tpm ? t("review-key-tpm") : t("review-key-typed")}</dd></div>
      {#if untouched.length || !others.length}
        <div>
          <dt>{t("review-untouched")}</dt>
          <dd>
            {#each untouched as other (other.name)}<span>{other.model || other.name} · {other.size} <small>{text(other.holds)}</small></span>{:else}{t("review-untouched-none")}{/each}
          </dd>
        </div>
      {/if}
    </dl>
  {:else}
    <p class="problem" role="alert">{t("problem-disk-gone")}</p>
  {/if}
  {#if problem}<p class="problem" role="alert">{text(problem)}</p>{:else if space}<p class="problem" role="status">{t("review-space")}</p>{/if}
  {#snippet buttons()}
    <Button size="lg" onclick={() => installer.go("protection")}>{t("back")}</Button>
    {#if disk?.erase}
      <button class="install" type="button" disabled={!ready || busy} onclick={install} onkeydown={enter}>{t("install-erase")}</button>
    {:else if disk}
      <Button variant="primary" size="lg" disabled={busy} onclick={install}>{t("install")}</Button>
    {:else}
      <Button variant="primary" size="lg" onclick={() => installer.go("disk")}>{t("erase-other")}</Button>
    {/if}
  {/snippet}
</Frame>

<style>
  dl { display: flex; flex-direction: column; margin: 0; }
  dl div { display: grid; grid-template-columns: 130px 1fr; gap: var(--enz-space-6); padding: var(--enz-space-5) 0; border-top: 1px solid var(--enz-border); }
  dl div:first-child { border-top: 0; padding-top: 0; }
  dt { color: var(--enz-text-muted); }
  dd { display: flex; flex-direction: column; gap: var(--enz-space-1); margin: 0; min-width: 0; overflow-wrap: anywhere; }
  small { font-size: var(--enz-text-footnote); color: var(--enz-text-muted); }
  .erase { display: flex; flex-direction: column; gap: var(--enz-space-5); padding: var(--enz-space-8); border-radius: var(--enz-shape-card); background: var(--enz-danger-soft); }
  .erase h2 { display: flex; align-items: center; gap: var(--enz-space-4); margin: 0; font-size: var(--enz-text-section); font-weight: var(--enz-weight-semibold); color: var(--enz-danger); }
  .erase p { margin: 0; }
  .erase :global(label), .erase :global(.hint) { color: var(--enz-text); }
  .strong { font-weight: var(--enz-weight-semibold); }
  .tick { display: flex; align-items: center; gap: var(--enz-space-5); cursor: pointer; }
  .tick input { flex: none; width: 18px; height: 18px; margin: 0; accent-color: var(--enz-accent-filled); }
  .empty { display: flex; align-items: center; gap: var(--enz-space-3); margin: 0; color: var(--enz-tone-success-fg); }
  .problem { margin: 0; color: var(--enz-error); }
  .install { height: 32px; padding: 0 var(--enz-space-8); border: 0; border-radius: var(--enz-shape-button); background: #d70015; color: #fff; font: inherit; font-weight: var(--enz-weight-medium); cursor: pointer; }
  .install:hover { background: #bb0012; }
  .install:disabled { opacity: var(--enz-opacity-disabled-surface); cursor: default; }
  @media (max-width: 480px) { dl div { grid-template-columns: 1fr; gap: var(--enz-space-1); } .install { min-height: 36px; } }
</style>
