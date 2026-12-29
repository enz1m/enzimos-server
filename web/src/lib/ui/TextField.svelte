<script lang="ts">
  let {
    value = $bindable(""),
    label,
    placeholder,
    type = "text",
    inputmode,
    autocomplete,
    autofocus = false,
    min,
    max,
    maxlength,
    hint,
    need,
    error,
  }: {
    value?: string;
    label: string;
    placeholder?: string;
    type?: "text" | "password" | "email" | "url" | "number";
    inputmode?: "none" | "text" | "tel" | "url" | "email" | "numeric" | "decimal" | "search";
    autocomplete?: AutoFill;
    /** Receives focus when its dialog opens. */
    autofocus?: boolean;
    min?: number;
    max?: number;
    maxlength?: number;
    hint?: string;
    need?: string | boolean;
    error?: string;
  } = $props();
  const id = $props.id();
</script>

<div class="field" class:invalid={!!error}>
  <label for={id}>{label}</label>
  <input data-need={need === true ? "" : need || undefined} {id} {type} {inputmode} {placeholder} {autocomplete} {min} {max} {maxlength} data-autofocus={autofocus || undefined} {value} oninput={(e) => (value = e.currentTarget.value)} aria-invalid={!!error} aria-describedby={error || hint ? `${id}-note` : undefined} />
  {#if error}<span class="error" id="{id}-note" role="alert">{error}</span>{:else if hint}<span class="hint" id="{id}-note">{hint}</span>{/if}
</div>

<style>
  .field { display: flex; flex-direction: column; gap: var(--enz-space-2); }
  label { font-size: var(--enz-text-footnote); font-weight: var(--enz-weight-medium); color: var(--enz-text-muted); }
  input {
    height: var(--enz-field-height);
    padding: 0 var(--enz-space-6);
    border: var(--enz-stroke-hairline) solid var(--enz-field-border);
    border-radius: var(--enz-shape-field);
    background: var(--enz-field);
    color: var(--enz-text);
    font: inherit;
  }
  input:hover { border-color: var(--enz-field-border-strong); }
  input:focus-visible { outline: var(--enz-stroke-focus-ring) solid var(--enz-focus-ring); outline-offset: 0; }
  .invalid input { border-color: var(--enz-error); }
  .error { font-size: var(--enz-text-footnote); color: var(--enz-error); }
  .hint { font-size: var(--enz-text-footnote); color: var(--enz-text-muted); }
  @media (pointer: coarse), (max-width: 720px) {
    input { min-height: 36px; }
  }
</style>
