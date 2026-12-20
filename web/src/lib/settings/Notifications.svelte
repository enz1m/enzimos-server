<script lang="ts">
  // Where the server's notifications go besides this dashboard and paired
  // computers: email, phone push and chat services, and webhooks.
  import { onMount } from "svelte";
  import { api } from "../api/client";
  import type { NotificationAgent } from "../api/generated/NotificationAgent";
  import type { NotificationLevel } from "../api/generated/NotificationLevel";
  import { describe } from "../errors";
  import { t } from "../i18n";
  import { Badge, Button, Dialog, Row, Section, Select, Switch, TextField, showToast } from "../ui";

  type Field = { key: string; secret?: boolean; optional?: boolean; options?: string[]; placeholder?: string };
  const FIELDS: Record<string, Field[]> = {
    smtp: [
      { key: "host", placeholder: "smtp.example.com" },
      { key: "port", optional: true, placeholder: "587" },
      { key: "security", options: ["starttls", "tls", "none"] },
      { key: "user", optional: true },
      { key: "password", secret: true, optional: true },
      { key: "from", placeholder: "server@example.com" },
      { key: "to", placeholder: "you@example.com" },
    ],
    ntfy: [{ key: "server", placeholder: "https://ntfy.sh" }, { key: "topic" }, { key: "token", secret: true, optional: true }],
    gotify: [{ key: "server", placeholder: "https://gotify.example.com" }, { key: "token", secret: true }],
    pushover: [{ key: "user", secret: true }, { key: "token", secret: true }],
    discord: [{ key: "url", secret: true, placeholder: "https://discord.com/api/webhooks/…" }],
    telegram: [{ key: "token", secret: true, placeholder: "123456:ABC…" }, { key: "chat" }],
    slack: [{ key: "url", secret: true, placeholder: "https://hooks.slack.com/services/…" }],
    webhook: [{ key: "url", placeholder: "https://example.com/hook" }, { key: "secret", secret: true, optional: true }],
  };
  const KINDS = Object.keys(FIELDS);
  const LAN_KINDS = new Set(["smtp", "ntfy", "gotify", "webhook"]);
  const EVENTS = ["disks", "temperature", "smart", "burn-in", "pools", "checks", "power", "network", "apps", "automation", "replication", "vms", "updates", "backups", "devices", "system", "summary"];
  const DEFAULT_EVENTS = EVENTS.filter((e) => e !== "summary");

  let {
    load = api.agents,
    preview,
    previewAdd = false,
    onopeninbox,
    onchanged,
  }: {
    load?: () => Promise<NotificationAgent[]>;
    /** Opens the first agent at once (screenshots). */
    preview?: boolean;
    /** Opens the Add notification channel dialog at once (screenshots). */
    previewAdd?: boolean;
    /** Navigates to the Notifications inbox page. */
    onopeninbox?: () => void;
    /** Notifies parent when configured agents change. */
    onchanged?: (agents: NotificationAgent[]) => void;
  } = $props();
  let agents = $state<NotificationAgent[] | null>(null);
  let summaryHour = $state("off");
  let error = $state("");

  async function refresh() {
    try {
      agents = await load();
      onchanged?.(agents);
    } catch (e) {
      error = describe(e);
      agents = [];
      onchanged?.([]);
    }
  }
  onMount(async () => {
    await refresh();
    if (preview && agents?.[1]) start(agents[1]);
    else if (previewAdd) start(null);
    try {
      const s = await api.alertSettings();
      summaryHour = s.summaryHour === undefined ? "off" : String(s.summaryHour);
    } catch {
      // Older servers have no summary.
    }
  });
  async function saveSummary(value: string) {
    summaryHour = value;
    try {
      await api.setAlertSettings(value === "off" ? {} : { summaryHour: Number(value) });
      showToast("success", value === "off" ? t("alerts-summary-off-saved") : t("alerts-summary-saved", { hour: `${value.padStart(2, "0")}:00` }));
    } catch (e) {
      showToast("error", describe(e));
    }
  }

  // Adding and changing an agent.
  let open = $state(false);
  let editing = $state<NotificationAgent | null>(null);
  let kind = $state("ntfy");
  let name = $state("");
  let enabled = $state(true);
  let allowLocalNetwork = $state(false);
  let level = $state<NotificationLevel>("warning");
  let events = $state<string[]>([]);
  let config = $state<Record<string, string>>(Object.fromEntries(FIELDS.ntfy.map((f) => [f.key, ""])));
  let busy = $state(false);
  let formError = $state("");
  function start(agent: NotificationAgent | null) {
    editing = agent;
    kind = agent?.kind ?? "ntfy";
    name = agent?.name ?? "";
    enabled = agent?.enabled ?? true;
    allowLocalNetwork = agent?.allowLocalNetwork ?? false;
    level = agent?.minLevel ?? "warning";
    events = agent ? [...agent.events] : [...DEFAULT_EVENTS];
    config = Object.fromEntries((FIELDS[kind] ?? []).map((f) => [f.key, (agent?.config?.[f.key] as string | undefined) ?? (f.options ? f.options[0] : "")]));
    formError = "";
    open = true;
  }
  const fields = $derived(FIELDS[kind] ?? []);
  const supportsLan = $derived(LAN_KINDS.has(kind));
  // Every field of the chosen kind has a value to bind to.
  $effect(() => {
    for (const f of fields) {
      if (config[f.key] === undefined) config[f.key] = f.options ? f.options[0] : "";
    }
    if (!supportsLan) allowLocalNetwork = false;
  });
  const missing = $derived(
    fields.some((f) => !f.optional && !f.secret && !(config[f.key] ?? "").trim()) ||
      fields.some((f) => f.secret && !f.optional && !(config[f.key] ?? "").trim() && !editing?.secretsSet.includes(f.key)),
  );
  const toggle = (event: string) => (events = events.includes(event) ? events.filter((e) => e !== event) : [...events, event]);
  async function save(thenTest = false) {
    busy = true;
    formError = "";
    const request = {
      name: name.trim() || t(`alerts-kind-${kind}`),
      kind,
      enabled,
      allowLocalNetwork: supportsLan ? allowLocalNetwork : false,
      minLevel: level,
      events,
      config,
    };
    try {
      const saved = editing ? await api.changeAgent(editing.id, request) : await api.addAgent(request);
      editing = saved;
      config = { ...saved.config } as Record<string, string>;
      if (thenTest) {
        await api.testAgent(saved.id);
        showToast("success", t("alerts-test-sent", { name: saved.name }));
      } else {
        showToast("success", t("alerts-saved", { name: saved.name }));
        open = false;
      }
      await refresh();
    } catch (e) {
      formError = describe(e);
      await refresh();
    } finally {
      busy = false;
    }
  }
  let confirmRemove = $state(false);
  async function remove() {
    confirmRemove = false;
    if (!editing) return;
    try {
      await api.removeAgent(editing.id);
      showToast("success", t("alerts-removed", { name: editing.name }));
      open = false;
      await refresh();
    } catch (e) {
      formError = describe(e);
    }
  }
  async function test(agent: NotificationAgent) {
    try {
      await api.testAgent(agent.id);
      showToast("success", t("alerts-test-sent", { name: agent.name }));
    } catch (e) {
      showToast("error", t("alerts-test-failed", { name: agent.name }), describe(e));
    }
    refresh();
  }
  const hours = ["off", ...Array.from({ length: 24 }, (_, h) => String(h))].map((value) => ({
    value,
    label: value === "off" ? t("alerts-summary-never") : `${value.padStart(2, "0")}:00`,
  }));
</script>

<Section title={t("alerts-title")}>
  {#snippet actions()}
    {#if onopeninbox}<Button variant="ghost" icon="bell" onclick={onopeninbox}>{t("settings-open-inbox")}</Button>{/if}
    <Button icon="plus" onclick={() => start(null)}>{t("alerts-add")}</Button>
  {/snippet}
  {#if error}<Row icon="triangle-alert" title={t("alerts-unavailable")} subtitle={error} />{/if}
  {#if agents && agents.length === 0 && !error}
    <Row icon="bell" title={t("alerts-none")} subtitle={t("alerts-none-hint")} />
  {/if}
  {#each agents ?? [] as agent (agent.id)}
    <Row
      icon="bell"
      title={agent.name}
      subtitle={[t(`alerts-kind-${agent.kind}`), t(`alerts-level-${agent.minLevel}`), agent.lastError ? t("alerts-last-failed", { error: agent.lastError }) : ""].filter(Boolean).join(" · ")}
      onclick={() => start(agent)}
    >
      {#snippet trailing()}
        {#if agent.lastError}<Badge tone="error">{t("alerts-failing")}</Badge>{:else if !agent.enabled}<Badge>{t("alerts-off")}</Badge>{/if}
      {/snippet}
      {#snippet aside()}<Button onclick={() => test(agent)}>{t("alerts-test")}</Button>{/snippet}
    </Row>
  {/each}
  <Row icon="calendar-clock" title={t("alerts-summary")} subtitle={t("alerts-summary-hint")}>
    {#snippet trailing()}
      {#if agents && agents.length === 0}<span class="muted">{t("alerts-summary-needs-service")}</span>{:else}<Select label={t("alerts-summary")} value={summaryHour} options={hours} onchange={saveSummary} />{/if}
    {/snippet}
  </Row>
</Section>

<Dialog bind:open title={editing ? t("alerts-change", { name: editing.name }) : t("alerts-add")} wide>
  <div class="form">
    {#if !editing}
      <div class="line"><span>{t("alerts-kind")}</span><Select label={t("alerts-kind")} bind:value={kind} options={KINDS.map((k) => ({ value: k, label: t(`alerts-kind-${k}`) }))} /></div>
    {/if}
    <p class="hint">{t(`alerts-kind-${kind}-hint`)}</p>
    <TextField label={t("alerts-name")} bind:value={name} placeholder={t(`alerts-kind-${kind}`)} />
    {#each fields as field (kind + field.key)}
      {#if field.options}
        <div class="line"><span>{t(`alerts-field-${field.key}`)}</span><Select label={t(`alerts-field-${field.key}`)} bind:value={config[field.key]} options={field.options.map((o) => ({ value: o, label: t(`alerts-security-${o}`) }))} /></div>
      {:else}
        <TextField
          label={t(`alerts-field-${field.key}`) + (field.optional ? ` ${t("alerts-optional")}` : "")}
          type={field.secret ? "password" : "text"}
          autocomplete="off"
          bind:value={config[field.key]}
          placeholder={field.secret && editing?.secretsSet.includes(field.key) ? t("alerts-secret-kept") : (field.placeholder ?? "")}
        />
      {/if}
    {/each}
    <div class="line">
      <span>{t("alerts-min-level")}</span>
      <Select label={t("alerts-min-level")} bind:value={level} options={(["info", "warning", "error"] as const).map((l) => ({ value: l, label: t(`alerts-level-${l}`) }))} />
    </div>
    <fieldset>
      <legend>{t("alerts-events")}</legend>
      <div class="events">
        {#each EVENTS as event (event)}
          <label><input type="checkbox" checked={events.includes(event)} onchange={() => toggle(event)} />{t(`alerts-event-${event}`)}</label>
        {/each}
      </div>
    </fieldset>
    <div class="line"><span>{t("alerts-enabled")}</span><Switch label={t("alerts-enabled")} bind:checked={enabled} /></div>
    {#if supportsLan}
      <div class="line"><span>{t("alerts-allow-lan")}</span><Switch label={t("alerts-allow-lan")} bind:checked={allowLocalNetwork} /></div>
      {#if allowLocalNetwork}<p class="hint">{t("alerts-allow-lan-warning")}</p>{/if}
    {/if}
    {#if missing || events.length === 0}<p class="muted">{events.length === 0 ? t("alerts-needs-event") : t("alerts-needs-fields")}</p>{/if}
    {#if formError}<p class="error" role="alert">{formError}</p>{/if}
  </div>
  {#snippet actions()}
    {#if editing}<Button variant="destructive" icon="trash-2" onclick={() => (confirmRemove = true)}>{t("alerts-remove")}</Button><span class="spacer"></span>{/if}
    <Button onclick={() => (open = false)}>{t("cancel")}</Button>
    <Button disabled={busy || missing || events.length === 0} onclick={() => save(true)}>{t("alerts-save-test")}</Button>
    <Button variant="primary" disabled={busy || missing || events.length === 0} onclick={() => save(false)}>{t("alerts-save")}</Button>
  {/snippet}
</Dialog>

<Dialog bind:open={confirmRemove} title={t("alerts-remove-title", { name: editing?.name ?? "" })}>
  <p class="muted">{t("alerts-remove-body")}</p>
  {#snippet actions()}
    <Button autofocus onclick={() => (confirmRemove = false)}>{t("cancel")}</Button>
    <Button variant="destructive" onclick={remove}>{t("alerts-remove")}</Button>
  {/snippet}
</Dialog>

<style>
  .form { display: flex; flex-direction: column; gap: var(--enz-space-5); color: var(--enz-text); }
  .line { display: flex; align-items: center; justify-content: space-between; gap: var(--enz-space-6); }
  .hint { margin: 0; color: var(--enz-text-muted); font-size: var(--enz-text-label); }
  fieldset { margin: 0; padding: 0; border: 0; }
  legend { margin-bottom: var(--enz-space-3); font-size: var(--enz-text-footnote); font-weight: var(--enz-weight-medium); color: var(--enz-text-muted); }
  .events { display: grid; grid-template-columns: repeat(auto-fill, minmax(170px, 1fr)); gap: var(--enz-space-3) var(--enz-space-6); }
  .events label { display: flex; align-items: center; gap: var(--enz-space-3); cursor: pointer; }
  .error { margin: 0; color: var(--enz-error); }
  .muted { margin: 0; color: var(--enz-text-muted); font-size: var(--enz-text-label); }
  .spacer { flex: 1; }
</style>
