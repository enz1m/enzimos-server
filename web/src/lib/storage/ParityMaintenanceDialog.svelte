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
    onCaptureEvidence?: (homeId: string) => Promise<Record<string, unknown> | null>;
    onRebuildAndVerify?: (homeId: string, confirm: string) => Promise<void>;
  } = $props();

  let busy = $state(false);
  let error = $state("");
  let evidence = $state<Record<string, unknown> | null>(null);
  let confirmText = $state("");

  async function capture() {
    if (!paritySet || !onCaptureEvidence) return;
    busy = true;
    error = "";
    try {
      evidence = await onCaptureEvidence(paritySet.homeId);
    } catch (e) {
      error = e instanceof Error ? e.message : "Could not capture diagnostic evidence.";
    } finally {
      busy = false;
    }
  }

  async function rebuild() {
    if (!paritySet || !onRebuildAndVerify) return;
    busy = true;
    error = "";
    try {
      await onRebuildAndVerify(paritySet.homeId, confirmText.trim());
      open = false;
    } catch (e) {
      error = e instanceof Error ? e.message : "Guided rebuild could not verify the parity set.";
    } finally {
      busy = false;
    }
  }
</script>

<Dialog bind:open wide title={"Guided parity maintenance · " + poolName}>
  {#if paritySet}
    <div class="maint">
      <div class="step-head">
        <strong>Parity set {paritySet.homeId.slice(0, 8)}</strong>
        <Badge tone="warning">
          {paritySet.state === "dirtyDegraded"
            ? "Offline · pending recovery"
            : paritySet.state === "frozen"
              ? "Frozen read-only"
              : "Attention required"}
        </Badge>
      </div>

      <p class="body">
        Write access stays paused until diagnostic evidence is captured, the full array passes a verified integrity check with zero mismatches, and all members are healthy.
      </p>

      <div class="step">
        <div class="step-head">
          <strong>1. Capture diagnostic evidence</strong>
          {#if evidence}<Badge tone="neutral">Captured</Badge>{/if}
        </div>
        <p class="muted">
          Reads member metadata, dm-integrity status, and mdadm state without modifying any disk data.
        </p>
        <div>
          <Button disabled={busy} onclick={capture}>
            {evidence ? "Refresh evidence" : "Capture evidence"}
          </Button>
        </div>
        {#if evidence}
          <pre class="evidence">{JSON.stringify(evidence, null, 2)}</pre>
        {/if}
      </div>

      <div class="step">
        <div class="step-head">
          <strong>2. Rebuild &amp; verify return to service</strong>
        </div>
        <p class="muted">
          Type <code>{paritySet.homeId}</code> to confirm guided rebuild, full integrity verification, and return to writable service.
        </p>
        <TextField label="Confirm parity set ID" bind:value={confirmText} placeholder={paritySet.homeId} />
        <div>
          <Button
            variant="primary"
            disabled={busy || !evidence || confirmText.trim() !== paritySet.homeId}
            onclick={rebuild}
          >
            Rebuild &amp; verify
          </Button>
        </div>
      </div>

      {#if error}
        <div class="err">
          <Icon name="triangle-alert" size={16} />
          <span>{error}</span>
        </div>
      {/if}
    </div>
  {/if}
</Dialog>

<style>
  .maint {
    display: flex;
    flex-direction: column;
    gap: var(--enz-space-5);
  }
  .step {
    display: flex;
    flex-direction: column;
    gap: var(--enz-space-3);
    padding: var(--enz-space-5);
    border-radius: var(--enz-shape-card);
    border: 1px solid var(--enz-border);
    background: var(--enz-surface-elevated);
  }
  .step-head {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: var(--enz-space-4);
  }
  .body,
  .muted {
    margin: 0;
    font-size: var(--enz-text-footnote);
    color: var(--enz-text-muted);
  }
  .evidence {
    margin: 0;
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
    align-items: center;
    gap: var(--enz-space-3);
    padding: var(--enz-space-3) var(--enz-space-4);
    border-radius: var(--enz-shape-row);
    background: var(--enz-danger-soft);
    color: var(--enz-danger);
    font-size: var(--enz-text-footnote);
  }
</style>
