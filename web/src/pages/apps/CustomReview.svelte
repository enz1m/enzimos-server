<script lang="ts">
  import { t } from "../../lib/i18n";
  import { customReason, customReasonText, describe } from "../../lib/errors";
  import { homeLabel, type Home } from "../../lib/storage/WorkloadHomes.svelte";
  import { Button, Dialog, Icon, Switch, TextField } from "../../lib/ui";
  import { readOnlySystem, type Service } from "./import";
  import { mainImage, publisher, send, type CustomApp, type Review, type Task } from "./custom";

  let { review, task, homes, busy = $bindable(false), onreadonly, onback, onstart }: {
    review: Review;
    task: Task;
    homes: Home[];
    busy?: boolean;
    /** Asks for the review again with this part's system files read-only or not. */
    onreadonly: (service: string, on: boolean) => Promise<void>;
    onback: () => void;
    onstart: (id?: string) => void;
  } = $props();

  let code = $state("");
  let codeError = $state("");
  let error = $state("");
  let details = $state(false);

  const plan = $derived(review.plan);
  const stack = $derived(plan.stack);
  const services = $derived(Object.entries(stack.services));
  const parts = $derived(services.map(([, s]) => s));
  const several = $derived(services.length > 1);
  const image = $derived(mainImage({ plan } as CustomApp));
  const newer = $derived(services.some(([key]) => review.previous?.images[key]?.manifest !== plan.images[key].manifest));
  const kind = $derived(
    task.kind === "add" ? "install"
    : task.kind === "replace" ? "save"
    : task.prior ? "back"
    : newer ? "update"
    : "start",
  );
  const newest = $derived(task.kind === "review" && !task.prior && !task.writable && !newer && task.app.desired);

  /** A reviewed app has only the names of its settings. */
  const names = (s: Service) => (Array.isArray(s.environment) ? (s.environment as string[]) : Object.keys(s.environment));

  type Line = { icon: string; text: string; full?: boolean };
  const lines = $derived.by(() => {
    const out: Line[] = [{ icon: "database", text: t("custom-may-data", { pool: homeLabel(homes, stack.pool), size: stack.dataGib }) }];
    if (plan.kept) out.push({ icon: "archive", text: t("custom-may-kept", { folders: (plan.confirmed_reuse ?? []).join(", ") }) });
    for (const m of parts.flatMap((s) => s.mounts)) {
      if (m.kind === "share") out.push({ icon: "folder", text: t(m.readOnly ? "custom-may-read-share" : "custom-may-change-share", { name: m.source }) });
      if (m.kind === "host") out.push({ icon: "folder", text: t(m.readOnly ? "custom-may-read-folder" : "custom-may-change-folder", { name: m.source }), full: true });
    }
    for (const p of parts.flatMap((s) => s.ports)) {
      const text = p.hostIp.startsWith("127.") ? "custom-may-port-local" : p.protocol === "udp" ? "custom-may-port-udp" : "custom-may-port";
      out.push({ icon: "globe", text: t(text, { port: String(p.published) }) });
    }
    if (stack.lan) out.push({ icon: "globe", text: t("custom-may-address", { address: stack.lan.address }) });
    out.push(parts.some((s) => s.hostNetwork)
      ? { icon: "network", text: t("custom-may-host-network"), full: true }
      : { icon: "network", text: t("custom-may-network") });
    const total = (pick: (s: (typeof parts)[number]) => number) => parts.reduce((sum, s) => sum + pick(s), 0);
    out.push({ icon: "cpu", text: t("custom-may-use", { memory: String(total((s) => s.memoryMib)), cpus: total((s) => s.cpus) }) });
    const secrets = [...new Set(parts.flatMap((s) => s.secrets))];
    if (secrets.length) out.push({ icon: "key-round", text: t("custom-may-secrets", { names: secrets.join(", ") }) });
    if (parts.some((s) => s.rootUser)) out.push({ icon: "user", text: t("custom-may-root"), full: true });
    if (parts.some((s) => s.privileged)) out.push({ icon: "server", text: t("custom-may-privileged"), full: true });
    if (parts.some((s) => s.hostPid || s.hostIpc)) out.push({ icon: "eye", text: t("custom-may-programs"), full: true });
    const devices = parts.flatMap((s) => s.devices);
    if (devices.length) out.push({ icon: "usb", text: t("custom-may-devices", { names: devices.join(", ") }), full: true });
    return out;
  });

  async function run(work: () => Promise<void>) {
    if (busy) return;
    busy = true;
    error = codeError = "";
    try {
      await work();
    } catch (e) {
      const reason = customReason(e);
      if (reason?.code === "wrong-code") codeError = customReasonText(reason);
      else error = describe(e);
    } finally {
      busy = false;
      code = "";
    }
  }
  const start = () => run(async () => {
    const reviewed = { ticket: review.ticket, revision: review.revision };
    let answer = await send<{ challenge?: string; id?: string }>("apply", reviewed);
    if (answer.challenge) answer = await send("apply", { ...reviewed, challenge: answer.challenge, code });
    onstart(answer.id);
  });
</script>

<Dialog
  bind:open={() => true, (open) => { if (!open) onback(); }}
  size="lg"
  dismissible={!busy}
  title={t(plan.full ? "custom-review-full" : "custom-review-" + kind, { name: stack.name })}
>
  <div class="review">
    {#if plan.full}
      <div class="warning">
        <Icon name="triangle-alert" size={16} />
        <div><strong>{t("custom-review-full-title", { name: stack.name })}</strong><span>{t("ui-custom-apps-this-stack-can-control-the-server")}</span></div>
      </div>
    {/if}
    {#if kind === "back"}<p>{t("ui-custom-apps-this-restores-the-prior-image-digests")}</p>{/if}
    {#if newest}<p>{t("custom-review-newest")}</p>{/if}
    <p>{t("custom-review-from", { publisher: publisher(image) })}</p>

    <div class="part">
      <h3>{t("custom-review-may")}</h3>
      <ul class="box list">
        {#each lines as line (line.icon + line.text)}
          <li class:full={line.full}><Icon name={line.icon} size={16} /><span>{line.text}</span></li>
        {/each}
      </ul>
    </div>

    <div class="box list">
      {#each services as [key, s] (key)}
        <div class="switch">
          <span>
            <strong>{t("ui-custom-apps-keep-system-files-read-only")}{several ? " · " + key : ""}</strong>
            <span class="hint">{readOnlySystem(s) ? t("ui-custom-apps-writes-only-to-folders") : t("custom-review-read-only-hint")}</span>
            {#if !readOnlySystem(s)}<span class="hint">{t("ui-custom-apps-system-files-are-lost")}</span>{/if}
          </span>
          <Switch
            label={t("ui-custom-apps-keep-system-files-read-only") + (several ? " · " + key : "")}
            disabled={busy}
            bind:checked={() => readOnlySystem(s), (on) => void run(() => onreadonly(key, on))}
          />
        </div>
      {/each}
    </div>

    <button type="button" class="more" aria-expanded={details} onclick={() => (details = !details)}>
      <span><strong>{t("ui-custom-apps-reviewed-plan-without-secret-values")}</strong><span class="hint">{t("custom-review-details-hint")}</span></span>
      <Icon name={details ? "chevron-down" : "chevron-right"} size={16} />
    </button>
    {#if details}
      {#each services as [key, s] (key)}
        {@const own = plan.images[key]}
        {@const old = review.previous?.images[key]}
        {@const command = [...(s.entrypoint ?? own.entrypoint), ...(s.command ?? (s.entrypoint === undefined ? own.command : []))]}
        {@const rows = [
          [t("custom-field-image"), s.image],
          [t("ui-custom-apps-reviewed-manifest"), own.manifest],
          ...(old && old.manifest !== own.manifest ? [[t("ui-custom-apps-previous-manifest"), old.manifest]] : []),
          [t("custom-field-command"), command.join(" ")],
          [t("custom-review-user"), String(plan.users[key])],
          ...s.mounts.map((m) => [t("custom-form-folders"), m.source + " → " + m.target]),
          ...s.ports.map((p) => [t("custom-review-port"), `${p.hostIp}:${p.published} → ${p.target}/${p.protocol}`]),
          ...(names(s).length ? [[t("custom-review-settings"), names(s).join(", ")]] : []),
          [t("ui-custom-apps-processes-2"), String(s.pids)],
          [t("ui-custom-apps-scratch-mib"), String(s.scratchMib)],
        ]}
        <div class="box">
          {#if several}<strong>{key}</strong>{/if}
          <dl>{#each rows as [name, value]}<dt>{name}</dt><dd>{value}</dd>{/each}</dl>
        </div>
      {/each}
    {/if}

    {#if plan.full}
      <TextField label={t("ui-custom-apps-root-authenticator-code")} inputmode="numeric" autocomplete="one-time-code" autofocus bind:value={code} error={codeError} />
    {/if}
    {#if error}<p class="error" role="alert">{error}</p>{/if}
  </div>
  {#snippet actions()}
    <Button autofocus={!plan.full} disabled={busy} onclick={onback}>{t(task.kind === "review" ? "ui-certificate-cancel" : "ui-custom-apps-back")}</Button>
    <Button variant="primary" disabled={busy} invalid={(plan.full && !/^\d{6}$/.test(code.trim()))} onclick={start}>{t(plan.full ? "custom-review-full-button" : `custom-review-${kind}-button`)}</Button>
  {/snippet}
</Dialog>

<style>
  .review { display: flex; flex-direction: column; gap: var(--enz-space-6); color: var(--enz-text); }
  p { margin: 0; color: var(--enz-text-muted); line-height: 1.45; }
  h3 { margin: 0; font-size: var(--enz-text-footnote); font-weight: var(--enz-weight-semibold); color: var(--enz-text-muted); text-transform: uppercase; letter-spacing: 0.03em; }
  .part { display: flex; flex-direction: column; gap: var(--enz-space-4); }
  .box { padding: var(--enz-space-5) var(--enz-space-6); border: var(--enz-stroke-hairline) solid var(--enz-border); border-radius: var(--enz-shape-card); background: var(--enz-surface); }
  .list { margin: 0; padding: 0; list-style: none; }
  .list > :global(* + *) { border-top: var(--enz-stroke-hairline) solid var(--enz-border); }
  li { display: flex; gap: var(--enz-space-5); padding: var(--enz-space-5) var(--enz-space-6); overflow-wrap: anywhere; }
  li > :global(.icon) { margin-top: 2px; color: var(--enz-text-muted); }
  li.full > :global(.icon) { color: var(--enz-warning); }
  .switch, .more { display: flex; align-items: center; justify-content: space-between; gap: var(--enz-space-6); padding: var(--enz-space-5) var(--enz-space-6); }
  .switch > span, .more > span { display: flex; flex-direction: column; gap: 2px; min-width: 0; }
  .switch strong, .more strong { font-weight: var(--enz-weight-medium); }
  .more { border: 0; border-radius: var(--enz-shape-row); background: none; color: inherit; font: inherit; text-align: start; cursor: pointer; }
  .more:hover { background: var(--enz-overlay-hover); }
  .hint { font-size: var(--enz-text-footnote); color: var(--enz-text-muted); line-height: 1.4; }
  .warning { display: flex; gap: var(--enz-space-5); padding: var(--enz-space-5) var(--enz-space-6); border-radius: var(--enz-shape-card); background: var(--enz-warning-soft); }
  .warning > div { display: flex; flex-direction: column; gap: 4px; line-height: 1.45; }
  dl { display: grid; grid-template-columns: minmax(110px, 1fr) minmax(0, 3fr); gap: 6px var(--enz-space-6); margin: 0; font-size: var(--enz-text-footnote); }
  dt { color: var(--enz-text-muted); }
  dd { margin: 0; font-family: var(--enz-font-mono); overflow-wrap: anywhere; }
  .error { color: var(--enz-error); }
  @media (max-width: 560px) {
    dl { grid-template-columns: 1fr; gap: 2px; }
    dd { margin-bottom: 6px; }
  }
</style>
