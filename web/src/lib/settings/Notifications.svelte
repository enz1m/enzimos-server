<script lang="ts">
  // Where the server's notifications go besides this dashboard and paired
  // computers: email, phone push and chat services, and webhooks.
  import { onMount } from "svelte";
  import { api } from "../api/client";
  import type { NotificationAgent } from "../api/generated/NotificationAgent";
  import type { NotificationLevel } from "../api/generated/NotificationLevel";
  import { describe } from "../errors";
  import { t } from "../i18n";
  import { Badge, Button, Dialog, Question, Row, Section, Select, SelectField, Switch, TextField, showToast } from "../ui";
  import { AGENT_FIELDS as FIELDS, AGENT_KINDS as KINDS, LAN_AGENT_KINDS as LAN_KINDS, buildAgentConfig } from "./notifications";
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
  let config = $state<Record<string, string>>(buildAgentConfig("ntfy"));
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
    config = buildAgentConfig(kind, agent?.config);
    formError = "";
    open = true;
  }
  function selectKind(next: string) {
    kind = next;
    config = buildAgentConfig(next);
    if (!LAN_KINDS.has(next)) allowLocalNetwork = false;
    formError = "";
  }
  const fields = $derived(FIELDS[kind] ?? []);
  const supportsLan = $derived(LAN_KINDS.has(kind));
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
      config = buildAgentConfig(kind, saved.config);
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

<Dialog
  bind:open
  icon="bell"
  facts={[
    { label: t("alerts-kind"), value: t(`alerts-kind-${kind}`) },
    { label: t("alerts-min-level"), value: t(`alerts-level-${level}`) },
  ]}
  title={editing ? t("alerts-change", { name: editing.name }) : t("alerts-add")}
>
  <div class="form">
    {#if !editing}
      <SelectField label={t("alerts-kind")} hint={t(`alerts-kind-${kind}-hint`)} bind:value={() => kind, selectKind} options={KINDS.map((k) => ({ value: k, label: t(`alerts-kind-${k}`) }))} />
    {:else}
      <p class="hint">{t(`alerts-kind-${kind}-hint`)}</p>
    {/if}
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
    {#if editing}<div><Button variant="destructive" icon="trash-2" onclick={() => (confirmRemove = true)}>{t("alerts-remove")}</Button></div>{/if}
  </div>
  {#snippet actions()}
    <Button onclick={() => (open = false)}>{t("cancel")}</Button>
    <Button disabled={busy || missing || events.length === 0} onclick={() => save(true)}>{t("alerts-save-test")}</Button>
    <Button variant="primary" disabled={busy || missing || events.length === 0} onclick={() => save(false)}>{t("alerts-save")}</Button>
  {/snippet}
</Dialog>

<Question
  bind:open={confirmRemove}
  icon="bell"
  title={t("alerts-remove-title", { name: editing?.name ?? "" })}
  text={t("alerts-remove-body")}
  confirm={t("alerts-remove")}
  destructive
  onconfirm={remove}
/>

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
</style>
