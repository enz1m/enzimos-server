<script lang="ts">
  import type { AssistantAccessChange } from "../api/generated/AssistantAccessChange";
  import { t } from "../i18n";
  import { accessText } from "./chat";

  let { changes }: { changes: AssistantAccessChange[] } = $props();
</script>

<table>
  <thead>
    <tr><th scope="col">{t("assistant-fact-people")}</th><th scope="col">{t("assistant-access-now")}</th><th scope="col">{t("assistant-access-then")}</th></tr>
  </thead>
  <tbody>
    {#each changes as { name, now, then } (name)}
      <tr><th scope="row">{name}</th><td>{accessText(now)}</td><td class:changes={now !== then}>{accessText(then)}</td></tr>
    {/each}
  </tbody>
</table>

<style>
  table { border-collapse: collapse; }
  th, td { padding: var(--enz-space-1) var(--enz-space-6) var(--enz-space-1) 0; text-align: start; vertical-align: top; }
  th:last-child, td:last-child { padding-inline-end: 0; }
  thead th { color: var(--enz-text-muted); font-weight: inherit; white-space: nowrap; }
  tbody th { font-weight: inherit; }
  .changes { font-weight: var(--enz-weight-semibold); }
</style>
