<script lang="ts">
  import Button from "../../lib/ui/Button.svelte";
  import Row from "../../lib/ui/Row.svelte";
  import Choices from "../Choices.svelte";
  import Frame from "../Frame.svelte";
  import { installer, type Draft, type State } from "../installer.svelte";

  let { state, draft }: { state: State; draft: Draft } = $props();
  const { t } = installer;
  const languages = $derived(state.languages.map(({ tag, name }) => ({ value: tag, name })));
  const keyboards = $derived(state.keyboards.map(({ id, name }) => ({ value: id, name })));
</script>

<Frame title={t("start-title")} intro={t("start-intro")} step={1}>
  <div class="lists">
    <section>
      <h2>{t("language")}</h2>
      <Choices options={languages} bind:value={draft.language} label={t("language")} tall>
        {#snippet item(option)}<span lang={option.value}>{option.name}</span>{/snippet}
      </Choices>
    </section>
    <section>
      <h2>{t("keyboard")}</h2>
      <Choices options={keyboards} bind:value={draft.keyboard} label={t("keyboard")} tall>
        {#snippet item(option)}{option.name}{/snippet}
      </Choices>
    </section>
  </div>
  {#if state.here}
    <section>
      <h2>{t("other-ways")}</h2>
      <div class="ways">
        <Row icon="laptop" title={t("way-web")} subtitle={t("way-web-about")} onclick={() => installer.tell("way", { way: "web" })} />
        <Row icon="file-text" title={t("way-text")} subtitle={t("way-text-about")} onclick={() => installer.tell("way", { way: "text" })} />
      </div>
    </section>
  {/if}
  {#snippet buttons()}
    <Button variant="primary" size="lg" onclick={() => installer.go("disk")}>{t("next")}</Button>
  {/snippet}
</Frame>

<style>
  .lists { display: grid; grid-template-columns: 1fr 1fr; gap: var(--enz-space-8); }
  section { display: flex; flex-direction: column; gap: var(--enz-space-4); min-width: 0; }
  h2 { margin: 0; font-size: var(--enz-text-body); font-weight: var(--enz-weight-semibold); }
  .ways { margin-inline: calc(-1 * var(--enz-space-5)); }
  @media (max-width: 480px) { .lists { grid-template-columns: 1fr; } }
</style>
