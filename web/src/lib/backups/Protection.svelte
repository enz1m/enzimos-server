<script lang="ts">
  import { t } from "../i18n";
  import { kindOn, kindText, nameOf, type Part } from "./bring";
  import type { LocalPlace } from "./overview";

  let { item, pool }: { item: Pick<Part, "name" | "id" | "smart">; pool: LocalPlace } = $props();
  const was = $derived(item.smart?.kind);
  const kind = $derived(kindOn(pool, item));
  const name = $derived(nameOf(item));
</script>

{#if pool.smart}
  {#if !was || was === "ordinary"}
    <p>{t("bring-kind-plain", { names: name, kind: t("folder-level-safe") })}</p>
  {:else if was !== kind}
    <p>{t(was === "single" ? "bring-kind-single" : "bring-kind-other", { name, was: t(kindText(was)), kind: t(kindText(kind)) })}</p>
  {/if}
  {#if kind !== "safe"}<p>{t("bring-kind-room", { safe: t("folder-level-safe"), name, kind: t(kindText(kind)) })}</p>{/if}
{:else if (was && was !== "ordinary") || item.id.startsWith("smart:")}
  <p>{t("bring-kind-ordinary", { name })}</p>
{/if}
