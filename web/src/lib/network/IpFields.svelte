<script lang="ts" module>
  export type IpForm = {
    v4: string; address: string; gateway: string; dns: string;
    v6: string; address6: string; gateway6: string;
  };

  /** The request's `ipv4` and `ipv6` objects. */
  export function toRequest(v: IpForm) {
    const dns = v.dns.split(/[\s,]+/).map((d) => d.trim()).filter(Boolean);
    return {
      ipv4: v.v4 === "manual" ? { method: "manual", address: v.address.trim(), gateway: v.gateway.trim(), dns } : { method: "auto", dns },
      ipv6: v.v6 === "manual" ? { method: "manual", address: v.address6.trim(), gateway: v.gateway6.trim() } : { method: v.v6 },
    };
  }

  /** The form for a connection's current settings. */
  export function fromProfile(p: { ipv4Method: string; ipv4Addresses: string[]; ipv4Gateway: string; ipv4Dns: string[]; ipv6Method: string; ipv6Addresses: string[]; ipv6Gateway: string } | null, current: string[] = []): IpForm {
    const v4addr = p?.ipv4Addresses[0] ?? current.find((a) => !a.includes(":")) ?? "";
    return {
      v4: p?.ipv4Method === "manual" ? "manual" : "auto",
      address: v4addr,
      gateway: p?.ipv4Gateway ?? "",
      dns: (p?.ipv4Dns ?? []).join(", "),
      v6: p?.ipv6Method === "manual" ? "manual" : p?.ipv6Method === "disabled" || p?.ipv6Method === "ignore" ? "off" : "auto",
      address6: p?.ipv6Addresses[0] ?? "",
      gateway6: p?.ipv6Gateway ?? "",
    };
  }
</script>

<script lang="ts">
  // IPv4 and IPv6 settings for an interface: automatic, fixed, or (IPv6) off.
  import { untrack } from "svelte";
  import { t } from "../i18n";
  import { Segmented, TextField } from "../ui";
  import { applyStaticLeaseDefaults, missingPrimaryGateway, type LiveIpLease } from "./network";

  let { value = $bindable(), live, primary = false }: { value: IpForm; live?: LiveIpLease | null; primary?: boolean } = $props();
  const noPrimaryGw = $derived(missingPrimaryGateway({ primary }, value));
  let prevV4 = untrack(() => value.v4);
  $effect(() => {
    const cur = value.v4;
    if (prevV4 !== "manual" && cur === "manual" && live) {
      const filled = applyStaticLeaseDefaults(untrack(() => value), live);
      value.address = filled.address;
      value.gateway = filled.gateway;
      value.dns = filled.dns;
    }
    prevV4 = cur;
  });
</script>

<fieldset>
  <legend>IPv4</legend>
  <Segmented label="IPv4" bind:value={value.v4} options={[{ value: "auto", label: t("net-auto") }, { value: "manual", label: t("net-fixed") }]} />
  {#if value.v4 === "manual"}
    <div class="pair">
      <TextField label={t("net-address")} bind:value={value.address} placeholder="192.168.1.20/24" hint={t("net-address-hint")} autocomplete="off" />
      <TextField label={t("net-gateway")} bind:value={value.gateway} placeholder="192.168.1.1" autocomplete="off" />
    </div>
    {#if noPrimaryGw}
      <p class="hint" role="alert">{t("net-primary-gateway-required")}</p>
    {/if}
  {:else}
    <p class="hint">{t("net-auto-hint")}</p>
  {/if}
  <TextField label={value.v4 === "manual" ? t("net-dns") : t("net-dns-override")} bind:value={value.dns} placeholder="1.1.1.1, 9.9.9.9" hint={t("net-dns-hint")} autocomplete="off" />
</fieldset>
<fieldset>
  <legend>IPv6</legend>
  <Segmented label="IPv6" bind:value={value.v6} options={[{ value: "auto", label: t("net-auto") }, { value: "manual", label: t("net-fixed") }, { value: "off", label: t("net-off") }]} />
  {#if value.v6 === "manual"}
    <div class="pair">
      <TextField label={t("net-address")} bind:value={value.address6} placeholder="fd00::20/64" autocomplete="off" />
      <TextField label={t("net-gateway")} bind:value={value.gateway6} placeholder="fd00::1" autocomplete="off" />
    </div>
  {:else if value.v6 === "off"}
    <p class="hint">{t("net-v6-off-hint")}</p>
  {/if}
</fieldset>

<style>
  fieldset { display: flex; flex-direction: column; gap: var(--enz-space-4); margin: 0; padding: 0; border: 0; }
  legend { margin-bottom: var(--enz-space-2); padding: 0; font-weight: var(--enz-weight-semibold); color: var(--enz-text); }
  .pair { display: grid; grid-template-columns: 1fr 1fr; gap: var(--enz-space-5); }
  .hint { margin: 0; color: var(--enz-text-muted); font-size: var(--enz-text-label); }
</style>
