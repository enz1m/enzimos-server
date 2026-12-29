<script lang="ts">
  import { onMount } from "svelte";
  import { request } from "../api/client";
  import { describe } from "../errors";
  import { t } from "../i18n";
  import { Button, Icon, Row, Section, Select, TextField, showToast } from "../ui";

  export type HardwareStatus = {
    governor: string | null;
    governors: string[];
    wifi: string[];
    wired: { name: string; enabled: boolean }[];
  };

  let {
    loadHardware,
    onLoaded,
  }: {
    loadHardware?: () => Promise<HardwareStatus>;
    onLoaded?: (status: HardwareStatus) => void;
  } = $props();

  let status = $state<HardwareStatus>();
  let governor = $state("");
  let device = $state("");
  let ssid = $state("");
  let password = $state("");
  let mac = $state("");
  const validMac = $derived(/^([\da-f]{2}:){5}[\da-f]{2}$/i.test(mac));
  let busy = $state(false);
  let error = $state("");
  let showTools = $state(false);
  const endpoint = "/settings/hardware";
  const choices = (names: string[]) => names.map((value) => ({ value, label: value }));

  async function update(action = "status", params: object = {}) {
    busy = true;
    error = "";
    try {
      if (action !== "status") {
        await request("POST", endpoint, { action, ...params });
        showToast("success", action === "send" ? t("settings-wol-sent") : t("settings-applied"));
      }
      status = loadHardware && action === "status"
        ? await loadHardware()
        : await request<HardwareStatus>("POST", endpoint, { action: "status" });
      governor = status.governor ?? "";
      device = status.wifi[0] ?? "";
      onLoaded?.(status);
    } catch (e) {
      error = describe(e);
    } finally {
      if (action === "wifi") password = "";
      busy = false;
    }
  }
  onMount(() => {
    void update();
  });
</script>

<Section title={t("settings-hw-connectivity")}>
  {#if status?.governors.length}
    <Row icon="cpu" title={t("settings-cpu-governor")} subtitle={t("settings-cpu-governor-hint")}>
      {#snippet trailing()}
        <span class="inline-control">
          <Select label={t("settings-cpu-governor")} bind:value={governor} options={choices(status?.governors ?? [])} />
          <Button disabled={busy || governor === status?.governor} onclick={() => update("governor", { name: governor })}>
            {t("settings-apply")}
          </Button>
        </span>
      {/snippet}
    </Row>
  {/if}

  {#each status?.wired ?? [] as port (port.name)}
    <Row
      icon="network"
      title={`Wake-on-LAN · ${port.name}`}
      subtitle={port.enabled ? t("settings-wol-on") : t("settings-wol-off")}
    >
      {#snippet trailing()}
        <Button disabled={busy} onclick={() => update("wol", { device: port.name, enabled: !port.enabled })}>
          {port.enabled ? t("settings-disable") : t("settings-enable")}
        </Button>
      {/snippet}
    </Row>
  {/each}

  <div class="disclosure">
    <button type="button" class="toggle" aria-expanded={showTools} onclick={() => (showTools = !showTools)}>
      <Icon name={showTools ? "chevron-down" : "chevron-right"} size={14} />
      {t("settings-lan-wifi-tools")}
    </button>
    {#if showTools}
      <div class="controls" data-form>
        <TextField label={t("settings-wol-send-label")} placeholder="00:11:22:33:44:55" bind:value={mac} need={!validMac && t("form-mac")} />
        <Button disabled={busy} invalid={!validMac} onclick={() => update("send", { mac })}>
          {t("settings-wol-send-button")}
        </Button>
      </div>
      {#if status?.wifi.length}
        <Row icon="globe" title={t("settings-wifi-join")} subtitle={t("settings-wifi-hint")} />
        <div class="controls" data-form>
          <Select label={t("settings-wifi-adapter")} bind:value={device} options={choices(status.wifi)} />
          <TextField label={t("settings-wifi-ssid")} need={!ssid.trim()} bind:value={ssid} />
          <TextField label={t("settings-wifi-password")} type="password" autocomplete="new-password" need={password.length < 8 && t("form-wifi")} bind:value={password} />
          <Button disabled={busy} invalid={!ssid.trim() || password.length < 8} onclick={() => update("wifi", { device, ssid, password })}>
            {t("settings-wifi-connect")}
          </Button>
        </div>
      {/if}
    {/if}
  </div>

  {#if error}
    <Row icon="triangle-alert" title={error}>
      {#snippet trailing()}<Button onclick={() => update()}>{t("startup-retry")}</Button>{/snippet}
    </Row>
  {/if}
</Section>

<style>
  .inline-control {
    display: inline-flex;
    align-items: center;
    gap: var(--enz-space-3);
  }
  .disclosure {
    display: flex;
    flex-direction: column;
    padding: var(--enz-space-2) var(--enz-space-4) var(--enz-space-3);
  }
  .toggle {
    display: inline-flex;
    align-items: center;
    gap: var(--enz-space-2);
    align-self: flex-start;
    padding: var(--enz-space-2) var(--enz-space-3);
    border: 0;
    border-radius: var(--enz-shape-row);
    background: none;
    color: var(--enz-text-muted);
    font: inherit;
    font-size: var(--enz-text-footnote);
    font-weight: var(--enz-weight-medium);
    cursor: pointer;
  }
  .toggle:hover {
    background: var(--enz-surface-hover);
    color: var(--enz-text);
  }
  .controls {
    display: flex;
    flex-wrap: wrap;
    align-items: end;
    gap: var(--enz-space-4);
    padding: var(--enz-space-4) var(--enz-space-3);
  }
  .controls :global(.field) {
    flex: 1 1 180px;
    min-width: 0;
  }
</style>
