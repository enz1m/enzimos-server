<script lang="ts">
  import { onMount } from "svelte";
  import { request } from "../api/client";
  import { describe } from "../errors";
  import { Button, Row, Section, SelectField, TextField, showToast } from "../ui";

  type Status = { governor: string | null; governors: string[]; wifi: string[]; wired: { name: string; enabled: boolean }[] };
  let status = $state<Status>();
  let governor = $state(""), device = $state(""), ssid = $state(""), password = $state(""), mac = $state("");
  let busy = $state(false), error = $state("");
  const endpoint = "/settings/hardware";
  const choices = (names: string[]) => names.map(value => ({ value, label: value }));

  async function update(action = "status", params: object = {}) {
    busy = true;
    error = "";
    try {
      if (action !== "status") {
        await request("POST", endpoint, { action, ...params });
        showToast("success", action === "send" ? "Wake packet sent" : "Settings applied");
      }
      status = await request<Status>("POST", endpoint, { action: "status" });
      governor = status.governor ?? "";
      device = status.wifi[0] ?? "";
    } catch (e) {
      error = describe(e);
    } finally {
      if (action === "wifi") password = "";
      busy = false;
    }
  }
  onMount(() => { void update(); });
</script>

<Section title="Power and connectivity">
  {#if status?.governors.length}
    <div class="controls">
      <SelectField label="CPU frequency governor" bind:value={governor} options={choices(status.governors)} />
      <Button disabled={busy || governor === status.governor} onclick={() => update("governor", { name: governor })}>Apply to all cores</Button>
    </div>
  {/if}
  {#each status?.wired ?? [] as port}
    <Row title={"Wake-on-LAN · " + port.name} subtitle={port.enabled ? "Magic packets enabled" : "Magic packets disabled"}>
      {#snippet trailing()}<Button disabled={busy} onclick={() => update("wol", { device: port.name, enabled: !port.enabled })}>{port.enabled ? "Disable" : "Enable"}</Button>{/snippet}
    </Row>
  {/each}
  <div class="controls">
    <TextField label="Wake another machine on this LAN" placeholder="00:11:22:33:44:55" bind:value={mac} />
    <Button disabled={busy || !/^([\da-f]{2}:){5}[\da-f]{2}$/i.test(mac)} onclick={() => update("send", { mac })}>Send wake packet</Button>
  </div>
  {#if status?.wifi.length}
    <Row title="Join Wi-Fi" subtitle="Switching networks can disconnect the dashboard. Use a WPA personal network." />
    <div class="controls">
      <SelectField label="Adapter" bind:value={device} options={choices(status.wifi)} />
      <TextField label="Network name" bind:value={ssid} />
      <TextField label="Wi-Fi password" type="password" autocomplete="new-password" bind:value={password} />
      <Button disabled={busy || !ssid || password.length < 8} onclick={() => update("wifi", { device, ssid, password })}>Connect</Button>
    </div>
  {/if}
  {#if error}<Row title={error}>{#snippet trailing()}<Button onclick={() => update()}>Retry</Button>{/snippet}</Row>{/if}
</Section>
<style>
  .controls { display: flex; flex-wrap: wrap; align-items: end; gap: var(--enz-space-4); padding: var(--enz-space-5); }
  .controls :global(.field) { flex: 1 1 180px; min-width: 0; }
</style>
