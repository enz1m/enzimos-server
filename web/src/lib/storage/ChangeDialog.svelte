<script lang="ts">
  // One privileged change: fill in the form, review the root service's plan,
  // then run exactly that plan and wait for it.
  import { tick, type Snippet } from "svelte";
  import { api, ApiFailure, runPlanned } from "../api/client";
  import type { Operation } from "../api/generated/Operation";
  import { describe, describeOperationError, sentence } from "../errors";
  import { t } from "../i18n";
  import { explain } from "../ui/validation";
  import { Button, Dialog, showToast, TextField } from "../ui";
  import PlanReview from "./PlanReview.svelte";

  type Request = { operation: string; params: Record<string, unknown> };
  let {
    open = $bindable(false),
    guard,
    title,
    reviewTitle,
    confirm,
    destructive = false,
    size,
    icon,
    mark,
    facts = [],
    prepare,
    confirmFor,
    reviewOptions,
    alternate,
    done,
    form,
    request,
    ondone,
    onrefused,
    datasetName,
    backgroundOnSteps,
    backgroundNotice,
    nothingToChange,
    warning,
  }: {
    open?: boolean;
    guard?:string;
    title: string;
    reviewTitle?: string;
    confirm: string;
    destructive?: boolean;
    size?: "sm" | "md" | "lg";
    icon?: string;
    mark?: Snippet<[size: number]>;
    facts?: { label: string; value: string }[];
    reviewOptions?: Snippet;
    alternate?: { submit: () => void; disabled: boolean };
    confirmFor?: (op: Operation) => string | undefined;
    done: string;
    form?: Snippet;
    request: () => Request | null;
    /** Finishes the change when that needs the server; `request` then only says that the form is complete. */
    prepare?: () => Promise<Request>;
    ondone?: (op: Operation) => void;
    /** The server turned the plan down; the form may offer what helps. */
    onrefused?: (error: unknown) => void;
    /** How to name a dataset whose pool has only an internal name. */
    datasetName?: (dataset: string) => string;
    backgroundOnSteps?: string[];
    backgroundNotice?: string;
    nothingToChange?: string;
    warning?: string;
  } = $props();

  type Stage = { kind: "form" } | { kind: "planning" } | { kind: "review"; op: Operation } | { kind: "running"; step: string };
  let stage = $state<Stage>({ kind: "form" });
  let error = $state("");
  let nothing = $state(false);
  let riskAccepted = $state(false);
  let password = $state("");
  let passwordError = $state("");
  $effect(() => {
    if (!open || stage.kind === "form") password = passwordError = "";
  });
  // After a failed run: what it left behind, and the button reviews again
  // instead of resubmitting a finished operation.
  let outcome = $state<"" | "unchanged" | "partial" | "unknown" | "configure">("");
  const UNCHANGED = new Set(["plan-stale", "plan-expired", "plan-invalid", "plan-changed", "disk-busy", "disk-in-use", "disk-no-identity", "disk-not-empty", "disk-not-found", "state-unreadable", "request-invalid", "operation-running"]);
  const PARTIAL = new Set(["erase-failed", "erase-incomplete", "disk-changed", "change-incomplete", "operation-uncertain"]);
  function judge(code: string | undefined) {
    const c = (code ?? "").split(": ")[0];
    outcome = c === "configure-rolled-back" ? "configure" : UNCHANGED.has(c) ? "unchanged" : PARTIAL.has(c) ? "partial" : "unknown";
  }
  let backButton = $state<HTMLElement>();
  let content = $state<HTMLElement>();
  async function backToForm() {
    stage = { kind: "form" };
    await tick();
    (content?.querySelector<HTMLElement>("[data-autofocus]") ?? content?.querySelector<HTMLElement>("input, select, textarea, button"))?.focus();
  }
  const busy = $derived(stage.kind === "planning" || stage.kind === "running");
  $effect(() => {
    if (stage.kind === "review") backButton?.querySelector<HTMLElement>("[data-autofocus]")?.focus();
  });

  $effect(() => {
    if (open) {
      stage = { kind: "form" };
      error = "";
      outcome = "";
      if (!form) plan();
    }
  });

  function reviewOnEnter(e: KeyboardEvent) {
    if (stage.kind !== "form" || e.key !== "Enter" || e.isComposing || e.defaultPrevented || e.repeat) return;
    const field = e.target;
    if (!(field instanceof HTMLInputElement) || !content?.contains(field) || field.form) return;
    const inputs = content.querySelectorAll('input:not([type=hidden],[type=checkbox],[type=radio],[type=file],[disabled],[readonly])');
    if (inputs.length !== 1 || inputs[0] !== field) return;
    e.preventDefault();
    void plan();
  }

  let recorded = $state<string>();
  let invalidated = $state(false);
  $effect(() => {
    if (stage.kind === "review" && recorded !== guard) invalidated = true;
  });
  async function plan() {
    recorded=guard;
    invalidated=false;
    let req = request();
    if (!req) {
      if (form && content) explain(content);
      return;
    }
    error = "";
    nothing = false;
    outcome = "";
    riskAccepted = false;
    stage = { kind: "planning" };
    try {
      if (prepare) req = await prepare();
      stage = { kind: "review", op: await api.plan(req.operation, req.operation === "system-update" ? { ...req.params, preview: true } : req.params) };
    } catch (e) {
      nothing = e instanceof ApiFailure && e.code === "unchanged" && (!!nothingToChange || e.message === "nothing to change");
      if (!nothing) error = sentence(e);
      onrefused?.(e);
      stage = { kind: "form" };
    }
  }

  function stepText(step: string) {
    if (step === "setup-update-starting") return t(step);
    const key = `step-${step}`;
    const text = t(key);
    return step && text !== key ? text : t("change-running");
  }

  let reconnecting = $state("");
  let wasLost = false;
  const inBackground = (op: Operation) => op.state === "running" && !!backgroundOnSteps?.includes(op.progress);
  function follow(op: Operation) {
    const ip = (op.operation === "network-change" ? op.plan.ipv4 : undefined) as { address?: string } | undefined;
    return runPlanned(op, {
      vmPoolWarning: riskAccepted && typeof op.plan.vmPoolWarning === "string" ? op.plan.vmPoolWarning : undefined,
      password: password || undefined,
      onprogress: (step) => (stage = { kind: "running", step }),
      onlost: (lost) => {
        if (op.operation === "system-update" && lost) {
          stage = { kind: "running", step: "setup-update-starting" };
          return;
        }
        wasLost = true;
        reconnecting = lost ? [t("net-reconnecting"), ip?.address].filter(Boolean).join(" ") : "";
      },
      until: backgroundOnSteps?.length ? inBackground : undefined,
    });
  }

  async function run(op: Operation) {
    if(invalidated||recorded!==guard)return;
    const doneMessage = done;
    reconnecting = "";
    wasLost = false;
    error = passwordError = "";
    stage = { kind: "running", step: "" };
    try {
      if (op.operation === "system-update") {
        const req = request();
        if (!req) throw new ApiFailure(409, "plan-stale", "");
        const preview = await api.plan(req.operation, { ...req.params, preview: true });
        const saved = preview.planSha256 === op.planSha256
          ? await api.plan(req.operation, { ...req.params, reviewed: preview.planSha256 })
          : preview;
        if (saved.planSha256 !== op.planSha256) {
          stage = { kind: "review", op: saved };
          error = t("update-review-changed");
          return;
        }
        op = saved;
      }
      const result = await follow(op).catch((e) => {
        if (op.operation === "system-rollback" && wasLost && e instanceof ApiFailure && e.code === "not-found") return { ...op, state: "completed" as const };
        throw e;
      });
      if (result.state === "completed") {
        open = false;
        showToast("success", doneMessage);
        ondone?.(result);
        return;
      }
      if (inBackground(result)) {
        open = false;
        showToast("info", backgroundNotice || doneMessage);
        ondone?.(result);
        return;
      }
      error = result.error === "update-failed" ? t("updates-not-installed") : describeOperationError(result.error, result.result);
      judge(result.error);
      showToast("error", outcome === "configure" ? t("change-failed-configure") : error);
      stage = { kind: "review", op };
    } catch (e) {
      if (op.operation === "system-update" && e instanceof ApiFailure && e.status === 401) return location.reload();
      if (e instanceof ApiFailure && e.code === "wrong-password") passwordError = sentence(e);
      else error = sentence(e);
      stage = { kind: "review", op };
    } finally {
      password = "";
    }
  }
</script>

<svelte:window onkeydown={reviewOnEnter} />

<Dialog
  bind:open
  title={stage.kind === "review" || stage.kind === "running" ? (reviewTitle ?? title) : title}
  dismissible={!busy}
  wide={stage.kind !== "form" && !size}
  {size}
  {icon}
  {mark}
  {facts}
  steps={form && facts.length ? [t("nav-settings"), t("change-review")] : []}
  step={stage.kind === "review" || stage.kind === "running" ? 1 : 0}
>
  <div class="content" bind:this={content} oninput={() => { if (stage.kind === "form") error = ""; }}>
    {#if stage.kind === "review"}
      {#if warning}<p class="outcome">{warning}</p>{/if}
      <svelte:boundary>
        <PlanReview plan={stage.op.plan} {datasetName} />
        {#snippet failed(err)}
          <p class="error" role="alert">{describe(err)}</p>
        {/snippet}
      </svelte:boundary>
      {#if reviewOptions}{@render reviewOptions()}{/if}
      {#if typeof stage.op.plan.vmPoolWarning === "string"}
        <label class="outcome"><input type="checkbox" bind:checked={riskAccepted} /> {stage.op.plan.vmPoolWarning}</label>
      {/if}
      {#if stage.op.needsPassword && !outcome}<TextField label={t("server-password")} type="password" autocomplete="current-password" bind:value={password} error={passwordError} />{/if}
      {#if invalidated}<p role="alert">Disk ownership changed. Go back and review the disks again.</p>{/if}
    {:else if stage.kind === "running"}
      <p class="status" role="status" aria-live="polite">{reconnecting || stepText(stage.step)}</p>
    {:else if stage.kind === "planning"}
      <p class="status" role="status" aria-live="polite">{t("change-planning")}</p>
    {:else if form}
      {@render form()}
    {/if}
    {#if nothing}<p class="status" role="status">{nothingToChange ?? t("change-nothing")}</p>{/if}
    {#if outcome}<p class="outcome">{t(`change-failed-${outcome}`)}</p>{/if}
    {#if outcome === "configure" && error}
      <details>
        <summary>{t("ui-smart-pool-technical-details")}</summary>
        <p class="error">{error}</p>
      </details>
    {:else if error}
      <p class="error" role="alert">{error}</p>
    {/if}
  </div>
  {#snippet actions()}
    {#if stage.kind === "review"}
      {@const op = stage.op}
      <span class="back" bind:this={backButton}>
        {#if form}<Button autofocus onclick={backToForm}>{t("change-back")}</Button>{:else}<Button autofocus onclick={() => (open = false)}>{t("cancel")}</Button>{/if}
      </span>
      {#if !outcome && (op.plan.forgets as { missing?: string[] } | null | undefined)?.missing?.length}<Button onclick={plan}>{t("plan-try-again")}</Button>{/if}
      {#if outcome}
        <Button variant="primary" onclick={plan}>{t("change-review-again")}</Button>
      {:else if alternate && !op.needsPassword}
        <Button variant="primary" disabled={alternate.disabled || invalidated || recorded !== guard} onclick={alternate.submit}>{confirm}</Button>
      {:else}
        <Button variant={destructive ? "destructive" : "primary"} disabled={(!!op.plan.vmPoolWarning&&!riskAccepted)||invalidated||recorded!==guard} invalid={!!op.needsPassword && !password} onclick={() => run(op)}>{confirmFor?.(op) ?? confirm}</Button>
      {/if}
    {:else if busy}
      <Button disabled>{t("cancel")}</Button>
      <Button variant={destructive && stage.kind === "running" ? "destructive" : "primary"} disabled>
        <span class="spinner" aria-hidden="true"></span>{stage.kind === "running" ? confirm : t("change-review")}
      </Button>
    {:else if form}
      <Button onclick={() => (open = false)}>{t("cancel")}</Button>
      <Button variant="primary" disabled={destructive && !request()} onclick={plan}>{t("change-review")}</Button>
    {:else}
      <Button onclick={() => (open = false)}>{t("close")}</Button>
    {/if}
  {/snippet}
</Dialog>

<style>
  .content { display: flex; flex-direction: column; gap: var(--enz-space-6); }
  .status { margin: 0; color: var(--enz-text-muted); }
  .outcome { margin: 0; font-weight: var(--enz-weight-semibold); color: var(--enz-text); }
  .error { margin: 0; color: var(--enz-error); white-space: pre-wrap; overflow-wrap: anywhere; max-height: 40vh; overflow: auto; }
  .back { display: contents; }
  .spinner {
    display: inline-block;
    width: 12px;
    height: 12px;
    margin-inline-end: var(--enz-space-3);
    border: 2px solid currentColor;
    border-right-color: transparent;
    border-radius: 50%;
    vertical-align: -2px;
    animation: spin 0.8s linear infinite;
  }
  @keyframes spin { to { transform: rotate(360deg); } }
  @media (prefers-reduced-motion: reduce) { .spinner { animation-duration: 2.4s; } }
</style>
