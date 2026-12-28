<script lang="ts">
  import { currentLocale, t } from "../i18n";

  let { absent }: { absent: string[] } = $props();
</script>

<p>{t("share-again-check")}{#if absent.length}<br />{t("share-again-absent", { names: new Intl.ListFormat(currentLocale()).format(absent) })}{/if}</p>

<style>
  p { margin: 0; color: var(--enz-text-muted); font-size: var(--enz-text-footnote); line-height: 1.5; overflow-wrap: anywhere; }
</style>
