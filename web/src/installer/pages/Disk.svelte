<script lang="ts">
  import Button from "../../lib/ui/Button.svelte";
  import Icon from "../../lib/ui/Icon.svelte";
  import Choices from "../Choices.svelte";
  import DiskLine from "../DiskLine.svelte";
  import Frame from "../Frame.svelte";
  import { installer, type Draft, type State } from "../installer.svelte";

  let { state, draft }: { state: State; draft: Draft } = $props();
  const { t } = installer;
  const usable = $derived(state.disks.filter((disk) => !disk.refused).map((disk) => ({ value: disk.id, disk })));
  const refused = $derived(state.disks.filter((disk) => disk.refused));
  const chosen = $derived(usable.some(({ value }) => value === draft.disk));
</script>

<Frame title={usable.length ? t("disk-title") : t("disk-none-title")} intro={usable.length ? t("disk-intro") : state.disks.length ? t("disk-none") : t("disk-none-found")} step={2}>
  {#if usable.length}
    <Choices options={usable} bind:value={draft.disk} label={t("disk-title")} onchoose={() => installer.go("disk")}>
      {#snippet item({ disk })}<DiskLine {disk} />{/snippet}
    </Choices>
  {/if}
  {#if refused.length}
    <section>
      <h2>{t("disk-unusable")}</h2>
      {#each refused as disk (disk.name)}<div class="refused"><DiskLine {disk} /></div>{/each}
    </section>
  {/if}
  <button class="again" type="button" onclick={() => installer.tell("rescan")}><Icon name="refresh-cw" size={14} />{t("disk-again")}</button>
  {#snippet buttons()}
    <Button size="lg" onclick={() => installer.go("start")}>{t("back")}</Button>
    <Button variant="primary" size="lg" disabled={!chosen} onclick={() => installer.go("server")}>{t("next")}</Button>
  {/snippet}
</Frame>

<style>
  section { display: flex; flex-direction: column; gap: var(--enz-space-4); }
  h2 { margin: 0; font-size: var(--enz-text-body); font-weight: var(--enz-weight-semibold); }
  .refused { padding: var(--enz-space-5) var(--enz-space-7); border-radius: var(--enz-shape-card); background: var(--enz-background); color: var(--enz-text-muted); }
  .again { align-self: flex-start; display: inline-flex; align-items: center; gap: var(--enz-space-3); padding: 0; border: 0; background: none; color: var(--enz-accent); font: inherit; cursor: pointer; }
</style>
