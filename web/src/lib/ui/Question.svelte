<script lang="ts">
  // A yes or no question: what happens in one sentence, Cancel, and a button
  // that names the action. Cancel has the focus first.
  import type { Snippet } from "svelte";
  import { t } from "../i18n";
  import Button from "./Button.svelte";
  import Dialog from "./Dialog.svelte";

  let {
    open = $bindable(false),
    icon,
    title,
    text,
    confirm,
    destructive = false,
    busy = false,
    error = "",
    onconfirm,
    children,
  }: {
    open?: boolean;
    icon: string;
    title: string;
    text: string;
    /** The label of the button, such as "Remove device". */
    confirm: string;
    destructive?: boolean;
    /** While the answer is carried out, the question stays open. */
    busy?: boolean;
    error?: string;
    onconfirm: () => void;
    /** More to know or to choose, below the sentence. */
    children?: Snippet;
  } = $props();
</script>

<Dialog bind:open {icon} {title} dismissible={!busy}>
  <div class="question-body">
    <p>{text}</p>
    {@render children?.()}
    {#if error}<p class="error" role="alert">{error}</p>{/if}
  </div>
  {#snippet actions()}
    <Button autofocus disabled={busy} onclick={() => (open = false)}>{t("cancel")}</Button>
    <Button variant={destructive ? "destructive" : "primary"} disabled={busy} onclick={onconfirm}>{confirm}</Button>
  {/snippet}
</Dialog>

<style>
  .question-body { display: flex; flex-direction: column; gap: var(--enz-space-5); }
  .question-body :global(p) { margin: 0; }
  .question-body .error { color: var(--enz-error); }
</style>
