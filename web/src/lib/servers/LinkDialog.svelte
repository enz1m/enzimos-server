<script lang="ts">
  // Links another server to this one: pick it or type its address, sign in
  // as one of its administrators, then type the code it shows.
  import { tick, untrack } from "svelte";
  import { api, ApiFailure } from "../api/client";
  import type { NearbyServer } from "../api/generated/NearbyServer";
  import type { Peer } from "../api/generated/Peer";
  import type { PeerJoinStart } from "../api/generated/PeerJoinStart";
  import type { PeerJoinStarted } from "../api/generated/PeerJoinStarted";
  import { describe } from "../errors";
  import { t } from "../i18n";
  import { Button, Dialog, Icon, Row, TextField } from "../ui";

  let {
    open = $bindable(false),
    server,
    loadNearby = api.nearbyServers,
    start = api.startLink,
    finish = api.finishLink,
    onlinked,
  }: {
    open?: boolean;
    server: string;
    loadNearby?: () => Promise<NearbyServer[]>;
    start?: (body: PeerJoinStart) => Promise<PeerJoinStarted>;
    finish?: (id: string, code: string) => Promise<Peer>;
    onlinked: (peer: Peer) => void;
  } = $props();

  let step = $state<"sign-in" | "code">("sign-in");
  let nearby = $state<NearbyServer[] | null>(null);
  let address = $state("");
  let name = $state("");
  let caFingerprint = $state("");
  let password = $state("");
  let totp = $state("");
  let needsTotp = $state(false);
  let code = $state("");
  let started = $state<PeerJoinStarted | null>(null);
  let error = $state("");
  let busy = $state(false);

  $effect(() => {
    if (!open) return;
    untrack(() => {
      step = "sign-in";
      address = name = caFingerprint = password = totp = code = error = "";
      needsTotp = false;
      started = null;
      nearby = null;
      loadNearby()
        .then((found) => (nearby = found))
        .catch(() => (nearby = []));
    });
  });

  function nearbyAddress(found: NearbyServer): string {
    const host = (found.host || found.name).trim().replace(/\.$/, "");
    return found.port && found.port !== 443 ? `${host}:${found.port}` : host;
  }

  function selectNearby(found: NearbyServer) {
    address = nearbyAddress(found);
  }

  function explain(e: unknown): string {
    if (e instanceof ApiFailure && ["unreachable", "link-failed"].includes(e.code)) return t("servers-link-unreachable");
    if (e instanceof ApiFailure && e.code === "update-this") return t("servers-link-update-this");
    if (e instanceof ApiFailure && e.code === "update-other") return t("servers-link-update-other");
    return describe(e);
  }

  const normalizedFingerprint = $derived(caFingerprint.replace(/[\s:]/g, ""));
  const fingerprintValid = $derived(/^[a-f0-9]{64}$/i.test(normalizedFingerprint));
  const fingerprintError = $derived(caFingerprint.trim() !== "" && !fingerprintValid ? t("servers-link-fingerprint-invalid") : "");
  const canStart = $derived(fingerprintValid && address.trim() !== "" && name.trim() !== "" && password !== "" && (!needsTotp || totp.trim() !== ""));
  const canFinish = $derived(/^\d{6}$/.test(code.replace(/[\s-]/g, "")));

  let codeForm = $state<HTMLElement>();
  async function signIn() {
    if (!canStart) return;
    busy = true;
    error = "";
    try {
      started = await start({ caFingerprint: normalizedFingerprint, address: address.trim(), name: name.trim(), password, ...(needsTotp ? { totpCode: totp.trim() } : {}) });
      step = "code";
      await tick();
      codeForm?.querySelector("input")?.focus();
    } catch (e) {
      if (e instanceof ApiFailure && e.code === "totp-required") {
        needsTotp = true;
        error = t("servers-link-totp");
      } else {
        error = explain(e);
      }
    } finally {
      busy = false;
    }
  }

  async function link() {
    if (!started || !canFinish) return;
    busy = true;
    error = "";
    try {
      const peer = await finish(started.joinId, code.replace(/[\s-]/g, ""));
      open = false;
      onlinked(peer);
    } catch (e) {
      error = explain(e);
      if (e instanceof ApiFailure && ["code-mismatch", "no-link"].includes(e.code)) {
        step = "sign-in";
        started = null;
        code = "";
      }
    } finally {
      busy = false;
    }
  }
</script>

<Dialog
  bind:open
  icon="server"
  steps={[t("login-submit"), t("servers-link-code")]}
  step={step === "code" ? 1 : 0}
  facts={[{ label: t("servers-link-address"), value: started?.server ?? (address.trim() || "–") }]}
  title={step === "code" && started ? t("servers-link-code-title", { server: started.server }) : t("servers-link-title")}
  dismissible={!busy}
>
  {#if step === "sign-in"}
    <div class="form">
      <p class="body">{t("servers-link-body", { server })}</p>
      {#if nearby === null}
        <p class="muted">{t("servers-link-looking")}</p>
      {:else if nearby.some((n) => !n.linked)}
        <span class="list-label" id="nearby-label">{t("servers-link-nearby")}</span>
        <div class="nearby" aria-labelledby="nearby-label">
          {#each nearby.filter((n) => !n.linked) as found (found.name)}
            <Row
              icon="server"
              title={found.name}
              subtitle={found.host}
              chevron={false}
              onclick={() => selectNearby(found)}
            >
              {#snippet trailing()}
                {#if address === nearbyAddress(found)}<Icon name="check" size={18} />{/if}
              {/snippet}
            </Row>
          {/each}
        </div>
      {/if}
      <TextField label={t("servers-link-address")} need={!address.trim() && t("servers-link-address-hint")} bind:value={address} hint={t("servers-link-address-hint")} />
      <TextField label={t("servers-link-fingerprint-label")} hint={t("servers-link-fingerprint-hint")} error={fingerprintError} need={!fingerprintValid && t("servers-link-fingerprint-hint")} bind:value={caFingerprint} autocomplete="off" />
      <TextField label={t("servers-link-account")} need={!name.trim() && t("form-admin")} bind:value={name} autocomplete="off" hint={t("servers-link-account-hint")} />
      <TextField label={t("login-password")} type="password" need={!password && t("form-admin-password")} bind:value={password} autocomplete="off" />
      {#if needsTotp}<TextField label={t("servers-link-totp-label")} need={!totp.trim()} bind:value={totp} autocomplete="one-time-code" />{/if}
      {#if error}<p class="error" role="alert">{error}</p>{/if}
    </div>
  {:else}
    <div class="form" bind:this={codeForm}>
      <p class="body">{t("servers-link-code-body", { server: started?.server ?? "" })}</p>
      <TextField label={t("servers-link-code")} need={!canFinish && t("servers-link-code-body", { server: address })} bind:value={code} autocomplete="one-time-code" placeholder="123 456" />
      {#if error}<p class="error" role="alert">{error}</p>{/if}
    </div>
  {/if}
  {#snippet actions()}
    <Button disabled={busy} onclick={() => (open = false)}>{t("cancel")}</Button>
    {#if step === "sign-in"}
      <Button variant="primary" disabled={busy} invalid={!canStart} onclick={signIn}>{t("servers-link-continue")}</Button>
    {:else}
      <Button variant="primary" disabled={busy} invalid={!canFinish} onclick={link}>{t("servers-link-confirm")}</Button>
    {/if}
  {/snippet}
</Dialog>

<style>
  .form { display: flex; flex-direction: column; gap: var(--enz-space-5); color: var(--enz-text); }
  .body, .muted, .error { margin: 0; }
  .muted { color: var(--enz-text-muted); }
  .error { color: var(--enz-danger); }
  .list-label { font-size: var(--enz-text-footnote); font-weight: var(--enz-weight-medium); color: var(--enz-text-muted); margin-bottom: calc(-1 * var(--enz-space-3)); }
  .nearby { display: flex; flex-direction: column; border-radius: var(--enz-radius-md); background: var(--enz-surface-alt); padding: var(--enz-space-1) var(--enz-space-3); }
</style>
