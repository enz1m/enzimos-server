<script lang="ts">
  let {
    value = $bindable(""),
    label,
    placeholder,
    rows = 3,
    hint,
    need,
    invalid = false,
  }: { value?: string; label: string; placeholder?: string; rows?: number; hint?: string; need?: string | boolean; invalid?: boolean } = $props();
  const id = $props.id();
</script>

<div class="field">
  <label for={id}>{label}</label>
  <textarea data-need={need === true ? "" : need || undefined} {id} {rows} {placeholder} spellcheck="false" class:invalid bind:value aria-invalid={invalid} aria-describedby={hint ? `${id}-note` : undefined}></textarea>
  {#if hint}<span class="hint" id="{id}-note">{hint}</span>{/if}
</div>

<style>
  .field { display: flex; flex-direction: column; gap: var(--enz-space-2); min-width: 0; }
  label { font-size: var(--enz-text-footnote); font-weight: var(--enz-weight-medium); color: var(--enz-text-muted); }
  textarea {
    width: 100%;
    box-sizing: border-box;
    padding: var(--enz-space-5) var(--enz-space-6);
    border: var(--enz-stroke-hairline) solid var(--enz-field-border);
    border-radius: var(--enz-shape-field);
    background: var(--enz-field);
    color: var(--enz-text);
    font: 12px/1.55 var(--enz-font-mono);
    resize: vertical;
  }
  textarea:hover { border-color: var(--enz-field-border-strong); }
  textarea:focus-visible { outline: var(--enz-stroke-focus-ring) solid var(--enz-focus-ring); outline-offset: 0; }
  textarea.invalid { border-color: var(--enz-error); }
  .hint { font-size: var(--enz-text-footnote); color: var(--enz-text-muted); }
</style>
