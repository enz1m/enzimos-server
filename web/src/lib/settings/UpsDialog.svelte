<script lang="ts">
  // Setting up the UPS: where the server reads it, when it shuts down on battery, which paired
  // computers shut down with it, and sharing it with other machines on the network.
  import { api, type UpsOverview } from "../api/client";
  import type { Device } from "../api/generated/Device";
  import type { DeviceList } from "../api/generated/DeviceList";
  import { describe } from "../errors";
  import { t } from "../i18n";
  import { Button, Dialog, IconButton, Segmented, Select, Switch, TextField, showToast } from "../ui";

  let {
    open = $bindable(false),
    overview,
    loadDevices = api.devices,
    save = api.setUps,
    server = "",
    onsaved,
  }: {
    open?: boolean;
    overview: UpsOverview;
    loadDevices?: () => Promise<DeviceList>;
    save?: typeof api.setUps;
    server?: string;
    onsaved?: () => void;
  } = $props();

  let mode = $state("off");
  let host = $state("");
  let port = $state("3493");
  let name = $state("ups");
  let user = $state("");
  let password = $state("");
  let charge = $state("30");
  let runtime = $state("5");
  let after = $state("0");
  let share = $state(false);
  let devices = $state<string[]>([]);
  let computers = $state<Device[]>([]);
  let busy = $state(false);
  let formError = $state("");

  $effect(() => {
    if (!open) return;
    const s = overview.settings;
    mode = s.mode;
    host = s.host;
    port = String(s.port || 3493);
    name = s.name || "ups";
    user = s.user;
    password = "";
    charge = String(s.charge);
    runtime = String(s.runtimeMinutes);
    after = String(s.afterMinutes);
    share = s.share;
    devices = [...s.devices];
    formError = "";
    loadDevices()
      .then((list) => (computers = list.devices))
      .catch(() => (computers = []));
  });

  const percent = [0, 10, 20, 30, 40, 50, 60, 70, 80, 90].map((n) => ({ value: String(n), label: n ? `${n}%` : t("power-ups-rule-off") }));
  const minutes = (list: number[]) => list.map((n) => ({ value: String(n), label: n ? t("power-minutes", { n }) : t("power-ups-rule-off") }));
  const missing = $derived(mode === "network" && (!host.trim() || !user.trim() || (!password && !overview.settings.passwordSet)));
  const noRule = $derived(mode !== "off" && charge === "0" && runtime === "0" && after === "0");

  const rules = $derived([
    charge !== "0" ? `${charge}%` : "",
    runtime !== "0" ? t("power-ups-fact-left", { n: Number(runtime) }) : "",
    after !== "0" ? t("power-ups-fact-after", { n: Number(after) }) : "",
  ].filter(Boolean));
  const facts = $derived([
    { label: t("power-ups"), value: t(`power-ups-mode-${mode}`) },
    ...(mode === "off" ? [] : [{ label: t("power-ups-rules"), value: rules.join(", ") || t("power-ups-rule-off") }]),
  ]);

  let reveal = $state(false);
  async function copy() {
    await navigator.clipboard?.writeText(overview.settings.sharePassword ?? "").catch(() => {});
    showToast("success", t("power-ups-copied"));
  }

  function toggle(id: string) {
    devices = devices.includes(id) ? devices.filter((d) => d !== id) : [...devices, id];
  }

  async function submit() {
    busy = true;
    formError = "";
    try {
      await save({
        mode,
        host: host.trim(),
        port: Number(port) || 3493,
        name: name.trim(),
        user: user.trim(),
        password,
        charge: Number(charge),
        runtimeMinutes: Number(runtime),
        afterMinutes: Number(after),
        share: mode === "usb" && share,
        devices,
      });
      showToast("success", mode === "off" ? t("power-ups-turned-off") : t("power-ups-saved"));
      open = false;
      onsaved?.();
    } catch (e) {
      formError = describe(e);
    } finally {
      busy = false;
    }
  }
</script>

<Dialog bind:open icon="battery-charging" {facts} title={t("power-ups-title")}>
  <div class="form">
    <Segmented
      label={t("power-ups-connection")}
      bind:value={mode}
      options={[
        { value: "off", label: t("power-ups-mode-off") },
        { value: "usb", label: t("power-ups-mode-usb"), icon: "usb" },
        { value: "network", label: t("power-ups-mode-network"), icon: "network" },
      ]}
    />
    <p class="hint">{t(`power-ups-mode-${mode}-hint`)}</p>
    {#if mode === "network"}
      <div class="pair">
        <TextField label={t("power-ups-host")} need={!host.trim()} bind:value={host} placeholder="nas.local" autocomplete="off" />
        <TextField label={t("power-ups-port")} bind:value={port} type="number" />
      </div>
      <TextField label={t("power-ups-name")} bind:value={name} hint={t("power-ups-name-hint")} autocomplete="off" />
      <div class="pair">
        <TextField label={t("power-ups-user")} need={!user.trim()} bind:value={user} autocomplete="off" />
        <TextField
          label={t("power-ups-password")}
          type="password"
          need={!password && !overview.settings.passwordSet} bind:value={password}
          autocomplete="new-password"
          placeholder={overview.settings.passwordSet ? t("alerts-secret-kept") : ""}
        />
      </div>
    {/if}
    {#if mode !== "off"}
      <fieldset>
        <legend>{t("power-ups-rules")}</legend>
        <p class="hint">{t("power-ups-rules-hint")}</p>
        <div class="line"><span>{t("power-ups-rule-charge")}</span><Select label={t("power-ups-rule-charge")} bind:value={charge} options={percent} /></div>
        <div class="line"><span>{t("power-ups-rule-runtime")}</span><Select label={t("power-ups-rule-runtime")} bind:value={runtime} options={minutes([0, 2, 5, 10, 15, 20, 30])} /></div>
        <div class="line"><span>{t("power-ups-rule-after")}</span><Select label={t("power-ups-rule-after")} bind:value={after} options={minutes([0, 1, 2, 5, 10, 15, 30, 60])} /></div>
        {#if noRule}<p class="warning">{t("power-ups-no-rule")}</p>{/if}
      </fieldset>
      <fieldset>
        <legend>{t("power-ups-computers")}</legend>
        <p class="hint">{t("power-ups-computers-hint")}</p>
        {#if computers.length === 0}
          <p class="hint">{t("power-ups-computers-none")}</p>
        {:else}
          <div class="computers">
            {#each computers as computer (computer.id)}
              <label><input type="checkbox" checked={devices.includes(computer.id)} onchange={() => toggle(computer.id)} />{computer.name}<span class="muted">{computer.account}</span></label>
            {/each}
          </div>
        {/if}
      </fieldset>
    {/if}
    {#if mode === "usb"}
      <div class="line">
        <span><strong>{t("power-ups-share")}</strong><small>{t("power-ups-share-hint")}</small></span>
        <Switch label={t("power-ups-share")} bind:checked={share} />
      </div>
      {#if share && overview.settings.share && overview.settings.sharePassword}
        <dl class="share">
          <dt>{t("power-ups-share-server")}</dt><dd>{(server || "server") + ".local:3493"}</dd>
          <dt>{t("power-ups-share-ups")}</dt><dd>ups</dd>
          <dt>{t("power-ups-user")}</dt><dd>{overview.settings.shareUser}</dd>
          <dt>{t("power-ups-password")}</dt>
          <dd class="secret">
            <code>{reveal ? overview.settings.sharePassword : "••••••••••••"}</code>
            <IconButton icon={reveal ? "eye-off" : "eye"} label={reveal ? t("power-ups-hide") : t("power-ups-show")} onclick={() => (reveal = !reveal)} />
            <IconButton icon="copy" label={t("power-ups-copy")} onclick={copy} />
          </dd>
        </dl>
      {:else if share}
        <p class="hint">{t("power-ups-share-after-save")}</p>
      {/if}
    {/if}
    {#if formError}<p class="error" role="alert">{formError}</p>{/if}
  </div>
  {#snippet actions()}
    <Button onclick={() => (open = false)}>{t("cancel")}</Button>
    <Button variant="primary" disabled={busy} invalid={missing} onclick={submit}>{t("power-ups-save")}</Button>
  {/snippet}
</Dialog>

<style>
  .form { display: flex; flex-direction: column; gap: var(--enz-space-5); color: var(--enz-text); }
  .pair { display: grid; grid-template-columns: 2fr 1fr; gap: var(--enz-space-5); }
  .line { display: flex; align-items: center; justify-content: space-between; gap: var(--enz-space-6); }
  .line span { display: flex; flex-direction: column; gap: var(--enz-space-1); }
  .line strong { font-weight: var(--enz-weight-semibold); }
  .line small { color: var(--enz-text-muted); font-size: var(--enz-text-label); }
  .hint { margin: 0; color: var(--enz-text-muted); font-size: var(--enz-text-label); }
  .warning { margin: 0; color: var(--enz-warning); font-size: var(--enz-text-label); }
  fieldset { display: flex; flex-direction: column; gap: var(--enz-space-3); margin: 0; padding: 0; border: 0; }
  legend { margin-bottom: var(--enz-space-2); padding: 0; font-weight: var(--enz-weight-semibold); color: var(--enz-text); }
  .computers { display: grid; grid-template-columns: repeat(auto-fill, minmax(220px, 1fr)); gap: var(--enz-space-3) var(--enz-space-6); }
  .computers label { display: flex; align-items: center; gap: var(--enz-space-3); cursor: pointer; }
  .computers .muted { color: var(--enz-text-muted); font-size: var(--enz-text-label); }
  .share { display: grid; grid-template-columns: max-content 1fr; gap: var(--enz-space-2) var(--enz-space-6); margin: 0; padding: var(--enz-space-5); border-radius: var(--enz-shape-row); background: var(--enz-surface-alt); }
  .share dt { color: var(--enz-text-muted); }
  .share dd { margin: 0; }
  .secret { display: flex; align-items: center; gap: var(--enz-space-2); }
  .error { margin: 0; color: var(--enz-error); }
</style>
