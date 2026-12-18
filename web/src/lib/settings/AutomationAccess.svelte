<script lang="ts">
  import { onMount } from "svelte";
  import { api } from "../api/client";
  import { Button, Row, Section } from "../ui";
  let enabled = $state<boolean>();
  let error = $state("");
  async function load(action: string) {
    try {
      error = "";
      enabled = (await api.automation<{enabled: boolean}>({action})).enabled;
    } catch { error = "Could not verify full access. Check the local console."; }
  }
  onMount(() => { void load("list"); });
</script>
<Section title="Automation" description="Root scripts and terminals can erase disks, read secrets and permanently change the server.">
  <Row icon="calendar-clock" title={enabled === undefined ? "Full access" : enabled ? "Full access is on" : "Full access is off"}
    subtitle={error || (enabled ? "Turning off disarms all full-access schedules and closes root terminals. It cannot undo changes." : "Press Alt+F2 on this server to enroll a root authenticator. Anyone at the keyboard can replace it.")}>
    {#snippet trailing()}
    {#if enabled}<Button variant="destructive" onclick={() => load("disable")}>Turn off</Button>{/if}
    <Button onclick={() => load("list")}>Refresh</Button>
    {/snippet}
  </Row>
</Section>
