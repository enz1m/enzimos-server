<script lang="ts">
  // Safe IP & DNS form shared between the desktop sticky rail and mobile dialog.
  import type { NetInterface } from "../api/client";
  import { t } from "../i18n";
  import { Badge, Button, Icon, Segmented, TextField } from "../ui";
  import type { IpForm } from "./IpFields.svelte";
  import { applyStaticLeaseDefaults, missingPrimaryGateway, primaryIpv4 } from "./network";

  let {
    interfaces = [],
    selected = $bindable(""),
    ip = $bindable(),
    mtu = $bindable(""),
    pending = false,
    embedded = false,
    onselect,
    onapply,
  }: {
    interfaces: NetInterface[];
    selected: string;
    ip: IpForm;
    mtu: string;
    pending?: boolean;
    /** When true, omits the outer card chrome (used inside the mobile sheet dialog). */
    embedded?: boolean;
    onselect?: (name: string) => void;
    onapply: () => void;
  } = $props();

  const current = $derived(interfaces.find((i) => i.name === selected) ?? interfaces[0] ?? null);
  const canMtu = $derived(current?.kind === "ethernet" || current?.kind === "bond");
  const currentIpv4 = $derived(primaryIpv4(current, true) || "Assigned by router");
  const noPrimaryGw = $derived(missingPrimaryGateway(current, ip));
  const invalidStatic = $derived((ip.v4 === "manual" && !ip.address.trim()) || noPrimaryGw);
</script>

<section class:rail-card={!embedded} class:embedded aria-label="Edit IP and DNS safely">
  {#if !embedded}
    <div class="card-head">
      <h3 class="card-title"><Icon name="sliders-horizontal" size={15} /> {t("net-card-safe-edit")}</h3>
      {#if interfaces.length > 1}
        <select
          class="nic-select"
          aria-label="Interface to edit"
          value={selected}
          onchange={(e) => onselect?.((e.currentTarget as HTMLSelectElement).value)}
        >
          {#each interfaces as iface (iface.name)}
            <option value={iface.name}>{iface.name}</option>
          {/each}
        </select>
      {:else if current}
        <Badge tone="neutral">{current.name}</Badge>
      {/if}
    </div>
  {:else if interfaces.length > 1}
    <div class="field-group">
      <label class="field-label" for="mobile-nic-select">Interface</label>
      <select
        id="mobile-nic-select"
        class="nic-select full"
        value={selected}
        onchange={(e) => onselect?.((e.currentTarget as HTMLSelectElement).value)}
      >
        {#each interfaces as iface (iface.name)}
          <option value={iface.name}>{iface.name}</option>
        {/each}
      </select>
    </div>
  {/if}

  {#if current}
    <div class="field-group">
      <span class="field-label">Address Mode</span>
      <div class="mode-toggle" role="radiogroup" aria-label="Address Mode">
        <button
          type="button"
          role="radio"
          aria-checked={ip.v4 === "auto"}
          class:active={ip.v4 === "auto"}
          onclick={() => (ip.v4 = "auto")}
        >
          DHCP
        </button>
        <button
          type="button"
          role="radio"
          aria-checked={ip.v4 === "manual"}
          class:active={ip.v4 === "manual"}
          onclick={() => (ip = applyStaticLeaseDefaults(ip, current))}
        >
          Static IP
        </button>
      </div>
    </div>

    {#if ip.v4 === "manual"}
      <TextField
        label="IPv4 Address"
        bind:value={ip.address}
        placeholder="192.168.1.20/24"
        autocomplete="off"
      />
      <TextField
        label={t("net-gateway")}
        bind:value={ip.gateway}
        placeholder="192.168.1.1"
        autocomplete="off"
      />
      {#if noPrimaryGw}
        <p class="gateway-alert" role="alert">{t("net-primary-gateway-required")}</p>
      {/if}
    {:else}
      <div class="field-group">
        <span class="field-label">IPv4 Address</span>
        <div class="readonly-field mono" title="Assigned automatically by DHCP">{currentIpv4}</div>
      </div>
    {/if}

    <TextField
      label="DNS Servers"
      bind:value={ip.dns}
      placeholder="1.1.1.1, 9.9.9.9"
      autocomplete="off"
    />

    <details class="advanced">
      <summary>Advanced (IPv6{canMtu ? " & MTU" : ""})</summary>
      <div class="advanced-body">
        <div class="field-group">
          <span class="field-label">IPv6</span>
          <Segmented
            label="IPv6"
            bind:value={ip.v6}
            options={[
              { value: "auto", label: t("net-auto") },
              { value: "manual", label: t("net-fixed") },
              { value: "off", label: t("net-off") },
            ]}
          />
        </div>
        {#if ip.v6 === "manual"}
          <TextField label="IPv6 Address" bind:value={ip.address6} placeholder="fd00::20/64" autocomplete="off" />
          <TextField label="IPv6 Gateway" bind:value={ip.gateway6} placeholder="fd00::1" autocomplete="off" />
        {/if}
        {#if canMtu}
          <TextField label={t("net-mtu")} type="number" bind:value={mtu} placeholder="1500" />
        {/if}
      </div>
    </details>

    <div class="safety-note">
      <Icon name="rotate-ccw" size={14} />
      <span>Reverts automatically in 2 min if you lose access.</span>
    </div>

    <div class="apply-wrap">
      <Button
        variant="primary"
        size="lg"
        disabled={pending || invalidStatic}
        onclick={onapply}
      >
        {t("net-test-save-changes")}
      </Button>
    </div>
  {:else}
    <p class="empty">No editable network interface found.</p>
  {/if}
</section>

<style>
  .rail-card {
    background: var(--enz-surface);
    border: 1px solid var(--enz-border);
    border-radius: var(--enz-shape-card);
    padding: var(--enz-space-7) var(--enz-space-8);
    display: flex;
    flex-direction: column;
    gap: var(--enz-space-5);
  }
  .embedded {
    text-align: start;
    display: flex;
    flex-direction: column;
    gap: var(--enz-space-5);
  }
  .card-head {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: var(--enz-space-4);
  }
  .card-title {
    margin: 0;
    font-size: var(--enz-text-body);
    font-weight: var(--enz-weight-semibold);
    color: var(--enz-text);
    display: inline-flex;
    align-items: center;
    gap: var(--enz-space-3);
  }
  .nic-select {
    height: 24px;
    padding: 0 var(--enz-space-4);
    border-radius: var(--enz-shape-badge);
    border: 1px solid var(--enz-border);
    background: var(--enz-surface-alt);
    color: var(--enz-text);
    font-family: var(--enz-font-mono);
    font-size: var(--enz-text-label);
    font-weight: var(--enz-weight-semibold);
    cursor: pointer;
  }
  .nic-select.full {
    height: var(--enz-field-height);
    border-radius: var(--enz-shape-field);
    width: 100%;
    padding: 0 var(--enz-space-5);
    font-size: var(--enz-text-body);
    background: var(--enz-field);
    border-color: var(--enz-field-border);
  }
  .field-group {
    display: flex;
    flex-direction: column;
    gap: var(--enz-space-2);
  }
  .field-label {
    font-size: var(--enz-text-label);
    font-weight: var(--enz-weight-medium);
    color: var(--enz-text-muted);
  }
  .mode-toggle {
    display: grid;
    grid-template-columns: 1fr 1fr;
    padding: 2px;
    border-radius: var(--enz-shape-button-group);
    background: var(--enz-surface-alt);
    border: 1px solid var(--enz-border);
  }
  .mode-toggle button {
    border: 0;
    background: transparent;
    color: var(--enz-text-muted);
    font: inherit;
    font-size: var(--enz-text-footnote);
    font-weight: var(--enz-weight-medium);
    height: 26px;
    border-radius: var(--enz-shape-button);
    cursor: pointer;
    transition: background var(--enz-motion-fast) ease, color var(--enz-motion-fast) ease;
  }
  .mode-toggle button.active {
    background: var(--enz-surface);
    color: var(--enz-text);
    font-weight: var(--enz-weight-semibold);
    box-shadow: var(--enz-elevation-1);
  }
  .readonly-field {
    height: var(--enz-field-height);
    padding: 0 var(--enz-space-5);
    border-radius: var(--enz-shape-field);
    border: 1px solid var(--enz-field-border);
    background: var(--enz-surface-elevated);
    color: var(--enz-text);
    display: flex;
    align-items: center;
    font-size: var(--enz-text-body);
  }
  .mono { font-family: var(--enz-font-mono); font-size: var(--enz-text-monospace); }
  .advanced summary {
    cursor: pointer;
    color: var(--enz-text-muted);
    font-size: var(--enz-text-footnote);
    font-weight: var(--enz-weight-medium);
    user-select: none;
  }
  .advanced-body {
    display: flex;
    flex-direction: column;
    gap: var(--enz-space-4);
    margin-top: var(--enz-space-4);
  }
  .safety-note {
    display: flex;
    align-items: center;
    gap: var(--enz-space-3);
    padding: var(--enz-space-4) var(--enz-space-5);
    border-radius: var(--enz-radius-md);
    background: var(--enz-warning-soft);
    color: var(--enz-tone-warning-fg);
    font-size: var(--enz-text-label);
    font-weight: var(--enz-weight-medium);
    line-height: 1.35;
  }
  .safety-note :global(.icon) { flex: none; }
  .apply-wrap :global(.button) { width: 100%; }
  .empty { margin: 0; color: var(--enz-text-muted); font-size: var(--enz-text-body); }
  .gateway-alert { margin: 0; font-size: var(--enz-text-label); color: var(--enz-danger, #c53030); }
</style>
