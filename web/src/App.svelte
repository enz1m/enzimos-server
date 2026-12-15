<script lang="ts">
  import { api } from "./lib/api/client";

  const health = api.health();
</script>

<main>
  <h1>enzimOS Server</h1>
  {#await health}
    <p>Connecting…</p>
  {:then h}
    <p>Version {h.version}</p>
  {:catch}
    <p>The server is not answering.</p>
  {/await}
</main>

<style>
  main { padding: var(--enz-space-11); }
  h1 { font-size: var(--enz-text-title1); font-weight: var(--enz-weight-semibold); margin: 0 0 var(--enz-space-4); }
  p { color: var(--enz-text-muted); }
</style>
