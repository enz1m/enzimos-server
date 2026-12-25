<script lang="ts">
  // One privileged change: fill in the form, review the root service's plan,
  // then run exactly that plan and wait for it.
  import { tick, type Snippet } from "svelte";
  import { api, ApiFailure, finished } from "../api/client";
  import type { Operation } from "../api/generated/Operation";
  import { describe, describeOperationError } from "../errors";
  import { t } from "../i18n";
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
    done,
    form,
    request,
    ondone,
    datasetName,
    backgroundOnSteps,
    backgroundNotice,
    nothingToChange,
    warning,
  }: {
    open?: boolean;
    guard?:string;
    title: string;
    /** The title while the plan is reviewed, such as "Erase 2 disks and create “fast”?". */
    reviewTitle?: string;
    /** The label of the button that runs the reviewed plan. */
    confirm: string;
    destructive?: boolean;
    size?: "sm" | "md" | "lg";
    /** Picks the layout together with `facts`, see Dialog. */
    icon?: string;
    /** Stands where the icon would, such as an app's tile. */
    mark?: Snippet<[size: number]>;
    /** What the change is about, for a change with many details. A form then shows its steps too. */
    facts?: { label: string; value: string }[];
    /** The confirm label for a particular plan, such as "Allow and update". */
    confirmFor?: (op: Operation) => string | undefined;
    /** The toast shown when it worked. */
    done: string;
    /** Without a form, the dialog plans as soon as it opens. */
    form?: Snippet;
    /** The change to plan, or null while the form is incomplete. */
    request: () => Request | null;
    /** Finishes the change when that needs the server; `request` then only says that the form is complete. */
    prepare?: () => Promise<Request>;
    ondone?: (op: Operation) => void;
    /** How to name a dataset whose pool has only an internal name. */
    datasetName?: (dataset: string) => string;
    /** Close the dialog and continue in the background once one of these steps starts. */
    backgroundOnSteps?: string[];
    backgroundNotice?: string;
    /** What to say when the server finds everything as asked already, if not the usual sentence. */
    nothingToChange?: string;
    /** Stands above the plan. */
    warning?: string;
  } = $props();

  type Stage = { kind: "form" } | { kind: "planning" } | { kind: "review"; op: Operation } | { kind: "running"; step: string };
  let stage = $state<Stage>({ kind: "form" });
  let error = $state("");
  let nothing = $state(false);
  let password = $state("");
  let passwordError = $state("");
  $effect(() => {
    if (!open || stage.kind === "form") password = passwordError = "";
  });
  // After a failed run: what it left behind, and the button reviews again
  // instead of resubmitting a finished operation.
  let outcome = $state<"" | "unchanged" | "partial" | "unknown">("");
  const UNCHANGED = new Set(["plan-stale", "plan-expired", "plan-invalid", "plan-changed", "disk-busy", "disk-in-use", "disk-no-identity", "disk-not-empty", "disk-not-found", "state-unreadable", "request-invalid", "operation-running"]);
  const PARTIAL = new Set(["erase-failed", "erase-incomplete", "disk-changed", "change-incomplete", "operation-uncertain"]);
  function judge(code: string | undefined) {
    const c = (code ?? "").split(": ")[0];
    outcome = UNCHANGED.has(c) ? "unchanged" : PARTIAL.has(c) ? "partial" : "unknown";
  }
  let backButton = $state<HTMLElement>();
  let content = $state<HTMLElement>();
  async function backToForm() {
    stage = { kind: "form" };
    await tick();
    (content?.querySelector<HTMLElement>("[data-autofocus]") ?? content?.querySelector<HTMLElement>("input, select, textarea, button"))?.focus();
  }
  const busy = $derived(stage.kind === "planning" || stage.kind === "running");
  // A destructive confirmation starts on the safe button.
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

  let recorded = $state<string>();
  let invalidated = $state(false);
  $effect(() => {
    if (stage.kind === "review" && recorded !== guard) invalidated = true;
  });
  async function plan() {
    recorded=guard;
    invalidated=false;
    let req = request();
    if (!req) return;
    error = "";
    nothing = false;
    outcome = "";
    stage = { kind: "planning" };
    try {
      if (prepare) req = await prepare();
      stage = { kind: "review", op: await api.plan(req.operation, req.params) };
    } catch (e) {
      nothing = e instanceof ApiFailure && e.code === "unchanged" && (!!nothingToChange || e.message === "nothing to change");
      if (!nothing) error = describe(e);
      stage = { kind: "form" };
    }
  }

  function stepText(step: string) {
    const key = `step-${step}`;
    const text = t(key);
    return step && text !== key ? text : t("change-running");
  }

  let reconnecting = $state("");
  async function submitAndFollow(op: Operation) {
    const until = performance.now() + 430_000;
    let submit = true;
    for (;;) {
      try {
        const current = submit ? await api.submit(op.id, op.planSha256, password || undefined) : await api.operation(op.id);
        reconnecting = "";
        if (current.state === "planned") return current;
        if (backgroundOnSteps?.length) {
          let opNow = current;
          while (opNow.state === "queued" || opNow.state === "running") {
            const step = opNow.progress ?? "";
            stage = { kind: "running", step };
            if (backgroundOnSteps.includes(step)) return opNow;
            await new Promise((resolve) => setTimeout(resolve, 600));
            opNow = await api.operation(opNow.id);
          }
          return opNow;
        }
        return await finished(current, (step) => (stage = { kind: "running", step }));
      } catch (e) {
        if (op.operation !== "network-change" || !(e instanceof ApiFailure && e.status === 0) || performance.now() >= until) throw e;
        // A dropped reply does not authorize submitting the change twice.
        submit = false;
        const ip = op.plan.ipv4 as {address?: string} | undefined;
        reconnecting = [t("net-reconnecting"), ip?.address].filter(Boolean).join(" ");
        await new Promise(resolve => setTimeout(resolve, 1500));
      }
    }
  }

  async function run(op: Operation) {
    if(invalidated||recorded!==guard)return;
    const doneMessage = done;
    reconnecting = "";
    error = passwordError = "";
    stage = { kind: "running", step: "" };
    try {
      const result = await submitAndFollow(op);
      if (result.state === "completed") {
        open = false;
        showToast("success", doneMessage);
        ondone?.(result);
        return;
      }
      if (result.state === "running" && backgroundOnSteps?.includes(result.progress ?? "")) {
        open = false;
        showToast("info", backgroundNotice || doneMessage);
        ondone?.(result);
        return;
      }
      error = describeOperationError(result.error, result.result);
      showToast("error", error);
      judge(result.error);
      stage = { kind: "review", op };
    } catch (e) {
      if (e instanceof ApiFailure && e.code === "wrong-password") passwordError = describe(e);
      else error = describe(e);
      stage = { kind: "review", op };
    } finally {
      password = "";
    }
  }
</script>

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
  <div class="content" bind:this={content}>
    {#if stage.kind === "review"}
      {#if warning}<p class="outcome">{warning}</p>{/if}
      <svelte:boundary>
        <PlanReview plan={stage.op.plan} {datasetName} />
        {#snippet failed(err)}
          <p class="error" role="alert">{describe(err)}</p>
        {/snippet}
      </svelte:boundary>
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
    {#if error}<p class="error" role="alert">{error}</p>{/if}
  </div>
  {#snippet actions()}
    {#if stage.kind === "review"}
      {@const op = stage.op}
      <span class="back" bind:this={backButton}>
        {#if form}<Button autofocus onclick={backToForm}>{t("change-back")}</Button>{:else}<Button autofocus onclick={() => (open = false)}>{t("cancel")}</Button>{/if}
      </span>
      {#if outcome}
        <Button variant="primary" onclick={plan}>{t("change-review-again")}</Button>
      {:else}
        <Button variant={destructive ? "destructive" : "primary"} disabled={invalidated||recorded!==guard||(op.needsPassword&&!password)} onclick={() => run(op)}>{confirmFor?.(op) ?? confirm}</Button>
      {/if}
    {:else if busy}
      <Button disabled>{t("cancel")}</Button>
      <Button variant={destructive && stage.kind === "running" ? "destructive" : "primary"} disabled>
        <span class="spinner" aria-hidden="true"></span>{stage.kind === "running" ? confirm : t("change-review")}
      </Button>
    {:else if form}
      <Button onclick={() => (open = false)}>{t("cancel")}</Button>
      <Button variant="primary" disabled={!request()} onclick={plan}>{t("change-review")}</Button>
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
