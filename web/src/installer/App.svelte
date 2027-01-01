<script lang="ts">
  import { installer } from "./installer.svelte";
  import Code from "./pages/Code.svelte";
  import Disk from "./pages/Disk.svelte";
  import Done from "./pages/Done.svelte";
  import Failed from "./pages/Failed.svelte";
  import Frame from "./Frame.svelte";
  import Over from "./pages/Over.svelte";
  import Progress from "./pages/Progress.svelte";
  import Protection from "./pages/Protection.svelte";
  import Review from "./pages/Review.svelte";
  import Server from "./pages/Server.svelte";
  import Sign from "./pages/Sign.svelte";
  import Start from "./pages/Start.svelte";

  const { t } = installer;
  installer.start();
  $effect(() => {
    document.documentElement.lang = installer.tag;
    document.documentElement.toggleAttribute("data-here", installer.state?.here ?? false);
    document.title = t("title");
  });
  const state = $derived(installer.state);
  const page = $derived(installer.draft?.page);
</script>

{#if installer.locked}
  <Code />
{:else if state && installer.draft}
  {@const phase = state.phase}
  {#if phase.name === "choosing"}
    {#if state.here && state.way === "web" && state.sign}
      <Sign sign={state.sign} />
    {:else if page === "disk"}
      <Disk {state} draft={installer.draft} />
    {:else if page === "server"}
      <Server draft={installer.draft} />
    {:else if page === "protection"}
      <Protection tpm={state.tpm} />
    {:else if page === "review"}
      <!-- What was typed for one disk never counts for another. -->
      {#key state.disks.find((disk) => disk.id === installer.draft?.disk)?.seen}
        <Review {state} draft={installer.draft} />
      {/key}
    {:else}
      <Start {state} draft={installer.draft} />
    {/if}
  {:else if phase.name === "countdown" || phase.name === "installing"}
    <Progress {state} {phase} />
  {:else if phase.name === "failed"}
    <Failed {state} {phase} />
  {:else if phase.name === "done"}
    <Done {state} {phase} />
  {:else}
    <Over {state} {phase} />
  {/if}
{:else}
  <Frame title={t("title")}><p class="wait">{installer.lost ? t("lost") : t("loading")}</p></Frame>
{/if}

<style>
  .wait { margin: 0; color: var(--enz-text-muted); }
</style>
