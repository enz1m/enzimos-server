<script lang="ts">
  import Frame from "../Frame.svelte";
  import { installer, type Phase, type State } from "../installer.svelte";

  let { state, phase }: { state: State; phase: Extract<Phase, { name: "over" }> } = $props();
  const { t } = installer;
  $effect(() => {
    if (installer.lost) installer.lost = false;
  });
</script>

{#if phase.action === "off"}
  <Frame title={t("done-switched-off")} intro={t("done-switched-off-about")} />
{:else}
  <Frame title={t("done-restarting")} intro={t("done-restarting-about")}>
    {#each state.addresses as address, i (address)}
      {#if i === 1}<p>{t("done-next-other")}</p>{/if}
      {#if state.here}<strong>{address}</strong>{:else}<a href={address}>{address}</a>{/if}
    {/each}
  </Frame>
{/if}

<style>
  a, strong { font-size: var(--enz-text-title3); font-weight: var(--enz-weight-semibold); }
  a { color: var(--enz-accent); }
</style>
