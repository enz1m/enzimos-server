<script lang="ts">
  import type { NetInterface } from "../api/client";
  import { t } from "../i18n";
  import { Badge, Button, Icon, Segmented, TextField } from "../ui";
  import type { IpForm } from "./IpFields.svelte";
  import { applyStaticLeaseDefaults, missingPrimaryGateway, primaryIpv4, useRouterAddress } from "./network";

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
  const maxMtu = $derived(current?.maxMtu ?? 9216);
  const invalidMtu = $derived(canMtu && mtu !== "" && (!Number.isInteger(Number(mtu)) || Number(mtu) < 1280 || Number(mtu) > maxMtu));
  const mtuHint = $derived(t("net-mtu-range", { max: String(maxMtu) }));
  const currentIpv4 = $derived(primaryIpv4(current, true) || t("net-ip-from-router"));
  const noPrimaryGw = $derived(missingPrimaryGateway(current, ip));
  const invalidStatic = $derived((ip.v4 === "manual" && !ip.address.trim()) || noPrimaryGw);
</script>

<section data-form class:rail-card={!embedded} class:embedded aria-label={t("net-card-safe-edit")}>
  {#if !embedded}
    <div class="card-head">
      <h3 class="card-title"><Icon name="sliders-horizontal" size={15} /> {t("net-card-safe-edit")}</h3>
      {#if interfaces.length > 1}
        <select
          class="nic-select"
          aria-label={t("net-interface")}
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
      <label class="field-label" for="mobile-nic-select">{t("net-interface")}</label>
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
      <span class="field-label">{t("net-address-mode")}</span>
      <div class="mode-toggle" role="radiogroup" aria-label={t("net-address-mode")}>
        <button
          type="button"
          role="radio"
          aria-checked={ip.v4 === "auto"}
          class:active={ip.v4 === "auto"}
          onclick={() => (ip = useRouterAddress(ip))}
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
          {t("net-static")}
        </button>
      </div>
    </div>

    {#if ip.v4 === "manual"}
      <TextField
        label={t("net-ipv4")}
        need={ip.v4 === "manual" && !ip.address.trim()} bind:value={ip.address}
        placeholder="192.168.1.20/24"
        autocomplete="off"
      />
      <TextField
        label={t("net-gateway")}
        need={noPrimaryGw && t("net-primary-gateway-required")} bind:value={ip.gateway}
        placeholder="192.168.1.1"
        autocomplete="off"
      />
      {#if noPrimaryGw}
        <p class="gateway-alert" role="alert">{t("net-primary-gateway-required")}</p>
      {/if}
    {:else}
      <div class="field-group">
        <span class="field-label">{t("net-ipv4")}</span>
        <div class="readonly-field mono">{currentIpv4}</div>
      </div>
    {/if}

    <TextField
      label={t("net-dns")}
      bind:value={ip.dns}
      placeholder="1.1.1.1, 9.9.9.9"
      autocomplete="off"
    />

    <details class="advanced">
      <summary>{t("net-advanced")} (IPv6{canMtu ? " · MTU" : ""})</summary>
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
          <TextField label={t("net-ipv6")} bind:value={ip.address6} placeholder="fd00::20/64" autocomplete="off" />
          <TextField label={t("net-ipv6-gateway")} bind:value={ip.gateway6} placeholder="fd00::1" autocomplete="off" />
        {/if}
        {#if canMtu}
          <TextField label={t("net-mtu")} type="number" need={invalidMtu} bind:value={mtu} min={1280} max={maxMtu} placeholder="1500" hint={mtuHint} error={invalidMtu ? mtuHint : undefined} />
        {/if}
      </div>
    </details>

    <div class="safety-note">
      <Icon name="rotate-ccw" size={14} />
      <span>{t("net-revert-short")}</span>
    </div>

    <div class="apply-wrap">
      <Button
        variant="primary"
        size="lg"
        disabled={pending} invalid={invalidStatic || invalidMtu}
        onclick={onapply}
      >
        {t("net-test-save-changes")}
      </Button>
    </div>
  {:else}
    <p class="empty">{t("net-none-editable")}</p>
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
