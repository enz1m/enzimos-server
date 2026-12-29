<script lang="ts">
  import { validate } from "../ui/validation";
  import { onMount } from "svelte";
  import { agentsApi } from "../api/client";
  import type { AgentAccess } from "../api/generated/AgentAccess";
  import type { AgentConnection } from "../api/generated/AgentConnection";
  import type { AgentOverview } from "../api/generated/AgentOverview";
  import { describe } from "../errors";
  import { relativeTime } from "../format";
  import { dateLocale, t } from "../i18n";
  import { Button, Dialog, IconButton, Question, Row, Section, Switch, TextField, showToast } from "../ui";
  import AgentAccessFields from "./AgentAccessFields.svelte";
  import { allowed } from "./agents";

  let { load = agentsApi.overview, preview }: { load?: () => Promise<AgentOverview>; preview?: "turn-on" | "change" } = $props();

  let overview = $state<AgentOverview>();
  let error = $state("");
  let busy = $state(false);
  let password = $state("");
  let turningOn = $state(false);
  let shown = $state<AgentConnection>();
  let changing = $state(false);
  let access = $state<AgentAccess>({ level: "look", sandboxes: false });
  let days = $state("");
  let removing = $state(false);

  const date = (seconds: number) => new Intl.DateTimeFormat(dateLocale(), { dateStyle: "medium" }).format(seconds * 1000);
  const ORDER = ["none", "look", "everyday", "manage"];
  const wider = $derived(
    !!shown &&
      (ORDER.indexOf(access.level) > ORDER.indexOf(shown.access.level) ||
        (access.sandboxes && !shown.access.sandboxes) ||
        (days !== "" && Date.now() / 1000 + Number(days) * 86400 > shown.expiresAt)),
  );
  const ready = $derived(!busy && (access.level !== "none" || access.sandboxes) && (!wider || !!password));

  async function refresh() {
    try {
      overview = await load();
      error = "";
    } catch (e) {
      error = describe(e);
    }
  }
  onMount(async () => {
    await refresh();
    if (preview === "turn-on") turningOn = true;
    if (preview === "change" && overview) change(overview.connections[0]);
  });

  /** Runs one change and shows its result; the dialog stays open when it fails. */
  async function run(action: () => Promise<void>): Promise<boolean> {
    if (busy) return false;
    busy = true;
    error = "";
    try {
      await action();
    } catch (e) {
      error = describe(e);
      return false;
    } finally {
      busy = false;
      password = "";
    }
    await refresh();
    return true;
  }

  async function toggle(on: boolean) {
    if (on) {
      error = password = "";
      turningOn = true;
    } else if (!(await run(() => agentsApi.setEnabled(false)))) {
      await refresh();
    }
  }
  async function turnOn() {
    if (password && await run(() => agentsApi.setEnabled(true, password))) turningOn = false;
  }
  function change(agent: AgentConnection) {
    shown = agent;
    access = { ...agent.access };
    error = password = days = "";
    changing = true;
  }
  async function save() {
    if (!ready) return;
    const id = shown!.id;
    const body = { access, days: days ? Number(days) : undefined, password: wider ? password : undefined };
    if (await run(() => agentsApi.change(id, body))) changing = false;
  }
  function remove(agent: AgentConnection) {
    shown = agent;
    error = "";
    removing = true;
  }
  async function disconnect() {
    const id = shown!.id;
    if (await run(() => agentsApi.disconnect(id))) removing = false;
  }
  async function copy() {
    try {
      await navigator.clipboard.writeText(overview!.address);
      showToast("success", t("copied"));
    } catch {
    }
  }
  async function saveCertificate() {
    try {
      const { caPem } = await agentsApi.certificate();
      const a = document.createElement("a");
      a.href = URL.createObjectURL(new Blob([caPem], { type: "application/x-pem-file" }));
      a.download = "enzimos-server-ca.pem";
      a.click();
      URL.revokeObjectURL(a.href);
    } catch (e) {
      error = describe(e);
    }
  }
  function summary(agent: AgentConnection) {
    return [...allowed(agent.access), t("agents-allowed-by", { name: agent.account })].join(" · ");
  }
  function used(agent: AgentConnection) {
    const last = agent.lastUsed == null
      ? t("agents-never-used")
      : t("agents-last-used", { when: relativeTime(agent.lastUsed), address: agent.lastAddress ?? "" });
    return `${last} · ${t("agents-ends-on", { date: date(agent.expiresAt) })}`;
  }
</script>

<div class="agents">
  <Section>
    <Row icon="sparkles" title={t("agents-use")} subtitle={t(overview?.enabled ? "agents-use-on" : "agents-use-off")}>
      {#snippet trailing()}
        <Switch size="row" label={t("agents-use")} disabled={!overview || busy} bind:checked={() => overview?.enabled ?? false, toggle} />
      {/snippet}
    </Row>
  </Section>
  {#if error && !turningOn && !changing && !removing}
    <p class="error" role="alert">{error}</p>
    {#if !overview}<div><Button onclick={refresh}>{t("startup-retry")}</Button></div>{/if}
  {/if}

  {#if overview?.enabled}
    {#if overview.connections.length}
      <Section title={t("agents-connected")}>
        {#each overview.connections as agent (agent.id)}
          <Row icon="sparkles" title={agent.name} subtitle={summary(agent)} detail={used(agent)} onclick={agent.mine ? () => change(agent) : undefined}
            {...agent.mine ? { aside: off } : { trailing: off }} />
          {#snippet off()}<Button variant="destructive" disabled={busy} onclick={() => remove(agent)}>{t("agents-disconnect")}</Button>{/snippet}
        {/each}
      </Section>
    {/if}
    <Section title={t(overview.connections.length ? "agents-connect-another" : "agents-connect-one")}>
      <Row icon="globe" title={overview.address} subtitle={t("agents-connect-hint")}>
        {#snippet trailing()}<IconButton target={overview?.address} icon="copy" label={t("copy")} onclick={copy} />{/snippet}
      </Row>
      <Row icon="shield-check" title={t("agents-certificate")} subtitle={t("agents-certificate-hint")}>
        {#snippet trailing()}<Button onclick={saveCertificate}>{t("agents-certificate-download")}</Button>{/snippet}
      </Row>
    </Section>
  {/if}
</div>

<Dialog bind:open={turningOn} icon="sparkles" title={t("agents-turn-on-title")} dismissible={!busy}>
  <form use:validate={() => !password} onsubmit={(e) => { e.preventDefault(); void turnOn(); }}>
    <p>{t("agents-turn-on-text")}</p>
    <ul>
      <li>{t("agents-turn-on-network")}</li>
      <li>{t("agents-turn-on-secrets")}</li>
    </ul>
    <TextField label={t("server-password")} type="password" autocomplete="current-password" autofocus bind:value={password} {error} />
  </form>
  {#snippet actions()}
    <Button disabled={busy} onclick={() => (turningOn = false)}>{t("cancel")}</Button>
    <Button variant="primary" disabled={busy} invalid={!password} onclick={turnOn}>{t("agents-turn-on")}</Button>
  {/snippet}
</Dialog>

<Dialog bind:open={changing} icon="sparkles" title={shown?.name ?? ""} dismissible={!busy}>
  {#if shown && overview}
    <form use:validate={() => !ready} onsubmit={(e) => { e.preventDefault(); void save(); }}>
      <AgentAccessFields bind:access bind:days levels={overview.levels} sandboxes={overview.sandboxes} ends={date(shown.expiresAt)}>
        {#if wider}
          <TextField label={t("server-password")} type="password" autocomplete="current-password" bind:value={password} {error} />
        {/if}
      </AgentAccessFields>
      {#if error && !wider}<p class="error" role="alert">{error}</p>{/if}
    </form>
  {/if}
  {#snippet actions()}
    <Button disabled={busy} onclick={() => (changing = false)}>{t("cancel")}</Button>
    <Button variant="primary" disabled={busy} invalid={!ready} onclick={save}>{t("settings-save")}</Button>
  {/snippet}
</Dialog>

<Question
  bind:open={removing}
  icon="sparkles"
  title={t("agents-disconnect-title", { name: shown?.name ?? "" })}
  text={t("agents-disconnect-text")}
  confirm={t("agents-disconnect")}
  destructive
  {busy}
  {error}
  onconfirm={disconnect}
/>

<style>
  .agents { display: flex; flex-direction: column; gap: var(--enz-space-10); }
  form { display: flex; flex-direction: column; gap: var(--enz-space-6); }
  p { margin: 0; }
  ul { display: grid; gap: var(--enz-space-3); margin: 0; padding-inline-start: var(--enz-space-9); }
  .error { color: var(--enz-error); }
</style>
