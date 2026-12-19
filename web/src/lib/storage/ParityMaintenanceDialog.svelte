<script lang="ts">
  import { Badge, Button, Dialog, Icon, TextField } from "../ui";
  import type { ParitySetStatus } from "./layout";

  let {
    open = $bindable(false),
    poolName,
    paritySet,
    onCaptureEvidence,
    onRebuildAndVerify,
  }: {
    open: boolean;
    poolName: string;
    paritySet: ParitySetStatus | null;
    onCaptureEvidence?: (
      homeId: string,
      onProgress?: (msg: string) => void,
    ) => Promise<Record<string, unknown> | null>;
    onRebuildAndVerify?: (
      homeId: string,
      confirm: string,
      onProgress?: (msg: string) => void,
    ) => Promise<void>;
  } = $props();

  let busy = $state(false);
  let error = $state("");
  let statusMsg = $state("");
  let evidence = $state<Record<string, unknown> | null>(null);
  let confirmText = $state("");
  let copied = $state(false);
  let reqSeq = 0;

  // Reset state (including busy) whenever dialog closes or target parity set changes (Design #4).
  $effect(() => {
    const target = paritySet?.homeId ?? "";
    const isOpen = open;
    void target;
    void isOpen;
    reqSeq += 1;
    evidence = null;
    confirmText = "";
    error = "";
    statusMsg = "";
    copied = false;
    busy = false;
  });

  async function copyId() {
    if (!paritySet) return;
    try {
      await navigator.clipboard.writeText(paritySet.homeId);
      copied = true;
      statusMsg = "Parity set ID copied.";
    } catch {
      statusMsg = "Copy the parity set ID shown above.";
    }
  }

  async function capture() {
    if (!paritySet) return;
    if (!onCaptureEvidence) {
      error = "Diagnostic capture is unavailable in this view.";
      return;
    }
    const targetId = paritySet.homeId;
    const seq = ++reqSeq;
    busy = true;
    error = "";
    confirmText = "";
    statusMsg = "Checking disks without changing files…";
    try {
      const res = await onCaptureEvidence(targetId, (msg) => {
        if (seq === reqSeq && paritySet?.homeId === targetId) statusMsg = msg;
      });
      if (seq !== reqSeq || paritySet?.homeId !== targetId) return;
      if (!res) {
        evidence = null;
        error = "Diagnostic check completed without returning an evidence bundle.";
        statusMsg = "";
        return;
      }
      evidence = res;
      statusMsg = "Diagnostic evidence captured. Review findings before continuing.";
    } catch (e) {
      if (seq !== reqSeq) return;
      evidence = null;
      confirmText = "";
      error = e instanceof Error ? e.message : "Could not capture diagnostic evidence.";
      statusMsg = "";
    } finally {
      if (seq === reqSeq) busy = false;
    }
  }

  async function rebuild() {
    if (!paritySet) return;
    if (!onRebuildAndVerify) {
      error = "Guided verification is unavailable in this view.";
      return;
    }
    const targetId = paritySet.homeId;
    const seq = ++reqSeq;
    busy = true;
    error = "";
    statusMsg = "Still checking disks — running full integrity verification…";
    try {
      await onRebuildAndVerify(targetId, confirmText.trim(), (msg) => {
        if (seq === reqSeq && paritySet?.homeId === targetId) statusMsg = msg;
      });
      if (seq !== reqSeq || paritySet?.homeId !== targetId) return;
      statusMsg = "Verification passed. Writable access restored.";
      open = false;
    } catch (e) {
      if (seq !== reqSeq) return;
      error = e instanceof Error ? e.message : "Guided verification did not complete; parity set remains read-only.";
      statusMsg = "";
    } finally {
      if (seq === reqSeq) busy = false;
    }
  }

  const isDirtyDegraded = $derived(paritySet?.state === "dirtyDegraded");
  const memberCount = $derived(
    evidence && Array.isArray(evidence.members) ? evidence.members.length : null,
  );
  const complete = $derived(evidence ? evidence.complete !== false : false);
</script>

<Dialog bind:open wide title={"Guided parity maintenance · " + poolName}>
  {#if paritySet}
    <div class="maint">
      <div class="step-head">
        <strong class="mono-wrap">Parity set {paritySet.homeId.slice(0, 8)}</strong>
        <Badge tone="warning">
          {paritySet.state === "dirtyDegraded"
            ? "Offline · pending recovery"
            : paritySet.state === "frozen"
              ? "Frozen read-only"
              : "Attention required"}
        </Badge>
      </div>

      {#if paritySet.folders?.length}
        <p class="body">
          <strong>Affected folders:</strong> {paritySet.folders.join(", ")}
        </p>
      {/if}

      <p class="body">
        Saving stays paused until disks are checked without changing files, all disks pass full integrity verification with zero mismatches, and every member is healthy.
      </p>

      <div class="step">
        <div class="step-head">
          <strong>1. Check disks without changing files</strong>
          {#if evidence}
            <Badge tone="neutral">{complete ? "Evidence complete" : "Partial diagnostics"}</Badge>
          {/if}
        </div>
        <p class="muted">
          Reads member metadata, integrity status, and array state without modifying any file data.
        </p>
        <div>
          <Button disabled={busy || !onCaptureEvidence} onclick={capture}>
            {busy && !evidence ? "Checking disks…" : evidence ? "Refresh disk check" : "Check disks without changing files"}
          </Button>
        </div>
        {#if evidence}
          <div class="summary-box">
            <p class="body">
              <strong>Summary:</strong>
              State <code>{String(evidence.state ?? paritySet.state)}</code>
              {#if memberCount != null} · {memberCount} member disk{memberCount === 1 ? "" : "s"} inspected{/if}
              {#if !complete} · Some diagnostic tools reported unavailable output{/if}.
            </p>
            <details class="diag-details">
              <summary>Technical diagnostics</summary>
              <pre class="evidence">{JSON.stringify(evidence, null, 2)}</pre>
            </details>
          </div>
        {/if}
      </div>

      <div class="step">
        <div class="step-head">
          <strong>2. Verify all disks and restore saving</strong>
        </div>
        {#if isDirtyDegraded}
          <div class="err" role="alert">
            <Icon name="triangle-alert" size={16} />
            <span>
              This parity set is dirty-degraded and cannot be rebuilt online by an integrity check. Keep it offline, replace the failed disk or evacuate/recreate the set after reviewing diagnostics.
            </span>
          </div>
        {:else}
          <p class="muted">
            Editing resumes only after every disk passes full verification with zero mismatches. Type the parity set ID below to confirm:
          </p>
          <div class="id-row">
            <code class="mono-wrap">{paritySet.homeId}</code>
            <Button onclick={copyId}>{copied ? "Copied" : "Copy ID"}</Button>
          </div>
          <TextField label="Confirm parity set ID" bind:value={confirmText} placeholder="" />
          <div>
            <Button
              variant="primary"
              disabled={busy || !onRebuildAndVerify || !evidence || confirmText.trim() !== paritySet.homeId}
              onclick={rebuild}
            >
              {busy && evidence ? "Verifying…" : "Verify and restore saving"}
            </Button>
          </div>
        {/if}
      </div>

      {#if statusMsg}
        <p class="status-msg" role="status">{statusMsg}</p>
      {/if}
      {#if error}
        <div class="err" role="alert">
          <Icon name="triangle-alert" size={16} />
          <span>{error}</span>
        </div>
      {/if}
    </div>
  {/if}
  {#snippet actions()}
    <Button onclick={() => (open = false)}>Close</Button>
  {/snippet}
</Dialog>

<style>
  .maint {
    display: flex;
    flex-direction: column;
    gap: var(--enz-space-5);
    min-width: 0;
  }
  .mono-wrap {
    overflow-wrap: anywhere;
    word-break: break-word;
  }
  .step {
    display: flex;
    flex-direction: column;
    gap: var(--enz-space-3);
    padding: var(--enz-space-5);
    border-radius: var(--enz-shape-card);
    border: 1px solid var(--enz-border);
    background: var(--enz-surface-elevated);
    min-width: 0;
  }
  .step-head {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: var(--enz-space-3);
    flex-wrap: wrap;
  }
  .id-row {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: var(--enz-space-3);
    padding: var(--enz-space-2) var(--enz-space-3);
    border-radius: var(--enz-shape-row);
    background: var(--enz-surface);
    border: 1px solid var(--enz-border);
    flex-wrap: wrap;
  }
  .body,
  .muted,
  .status-msg {
    margin: 0;
    font-size: var(--enz-text-footnote);
    color: var(--enz-text-muted);
    overflow-wrap: anywhere;
  }
  .status-msg {
    color: var(--enz-text);
  }
  .summary-box {
    display: flex;
    flex-direction: column;
    gap: var(--enz-space-2);
  }
  .diag-details summary {
    cursor: pointer;
    font-size: var(--enz-text-footnote);
    color: var(--enz-text-muted);
  }
  .evidence {
    margin: var(--enz-space-2) 0 0;
    padding: var(--enz-space-4);
    border-radius: var(--enz-shape-row);
    background: var(--enz-surface);
    border: 1px solid var(--enz-border);
    font-family: var(--enz-font-mono);
    font-size: var(--enz-text-caption);
    max-height: 180px;
    overflow: auto;
  }
  .err {
    display: flex;
    align-items: flex-start;
    gap: var(--enz-space-3);
    padding: var(--enz-space-3) var(--enz-space-4);
    border-radius: var(--enz-shape-row);
    background: var(--enz-danger-soft);
    border-left: 3px solid var(--enz-danger);
    color: var(--enz-text);
    font-size: var(--enz-text-footnote);
  }
</style>
