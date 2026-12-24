<script lang="ts">
  import Frame from "../Frame.svelte";
  import { installer } from "../installer.svelte";

  const { t } = installer;
  let code = $state("");
  let wrong = $state(false);
  let busy = $state(false);
  let field: HTMLInputElement;
  const digits = $derived(code.replace(/\D/g, "").slice(0, 6));

  async function open(event: SubmitEvent) {
    event.preventDefault();
    if (digits.length !== 6 || busy) return;
    busy = true;
    try {
      wrong = !(await installer.enter(digits));
    } catch {
      installer.lost = true;
    }
    busy = false;
    if (wrong) code = "";
    field?.focus();
  }
  $effect(() => field.focus());
</script>

<Frame title={t("code-title")} intro={t("code-intro")} narrow>
  <form id="code" onsubmit={open}>
    <input
      bind:this={field}
      value={code}
      oninput={(event) => {
        code = event.currentTarget.value;
        wrong = false;
      }}
      type="text"
      inputmode="numeric"
      autocomplete="one-time-code"
      maxlength="7"
      disabled={installer.wait > 0}
      aria-label={t("code-label")}
      aria-invalid={wrong}
    />
    {#if installer.wait > 0}
      <p class="problem" role="alert">{t("code-wait", { seconds: installer.wait })}</p>
    {:else if wrong}
      <p class="problem" role="alert">{t("code-wrong")}</p>
    {:else if installer.ended}
      <p role="status">{t("session-ended")}</p>
    {/if}
  </form>
  {#snippet buttons()}
    <button class="open" type="submit" form="code" disabled={digits.length !== 6 || busy || installer.wait > 0}>{t("code-open")}</button>
  {/snippet}
</Frame>

<style>
  form { display: flex; flex-direction: column; gap: var(--enz-space-5); }
  input {
    width: 100%;
    height: 56px;
    border: 1px solid var(--enz-field-border-strong);
    border-radius: var(--enz-shape-card);
    background: var(--enz-field);
    color: var(--enz-text);
    font: 600 28px var(--enz-font-ui);
    font-variant-numeric: tabular-nums;
    letter-spacing: 0.3em;
    text-align: center;
  }
  input:disabled { opacity: var(--enz-opacity-disabled); }
  p { margin: 0; color: var(--enz-text-muted); }
  .problem { color: var(--enz-error); }
  .open { flex: 1; height: 36px; border: 0; border-radius: var(--enz-shape-button); background: var(--enz-accent-filled); color: var(--enz-accent-filled-ink); font: inherit; font-weight: var(--enz-weight-medium); cursor: pointer; }
  .open:hover { background: var(--enz-accent-filled-hover); }
  .open:disabled { opacity: var(--enz-opacity-disabled); cursor: default; }
</style>
