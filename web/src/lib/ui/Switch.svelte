<script lang="ts">
  let {
    checked = $bindable(false),
    label,
    disabled = false,
    onchange,
  }: { checked?: boolean; label: string; disabled?: boolean; onchange?: (checked: boolean) => void } = $props();

  function toggle() {
    checked = !checked;
    onchange?.(checked);
  }
</script>

<button class="switch" class:on={checked} type="button" role="switch" aria-checked={checked} aria-label={label} {disabled} onclick={toggle}>
  <span class="thumb"></span>
</button>

<style>
  /* enzUI's medium switch: 40 x 22 track, 18 px thumb, 2 px inset. */
  .switch {
    position: relative;
    flex: none;
    width: 40px;
    height: 22px;
    padding: 0;
    border: 0;
    border-radius: var(--enz-radius-full);
    background: color-mix(in srgb, var(--enz-text) 18%, transparent);
    cursor: pointer;
    transition: background var(--enz-motion-normal) ease;
  }
  :global(:root[data-theme="dark"]) .switch:not(.on) { background: color-mix(in srgb, var(--enz-text) 24%, transparent); }
  @media (prefers-color-scheme: dark) {
    :global(:root:not([data-theme="light"])) .switch:not(.on) { background: color-mix(in srgb, var(--enz-text) 24%, transparent); }
  }
  .switch.on { background: var(--enz-accent); }
  .thumb {
    position: absolute;
    top: 2px;
    left: 2px;
    width: 18px;
    height: 18px;
    border-radius: 50%;
    background: #fff;
    box-shadow: 0 1px 2px rgb(0 0 0 / 0.18);
    transition: transform var(--enz-motion-normal) ease;
  }
  .on .thumb { transform: translateX(18px); }
  .switch:disabled { opacity: var(--enz-opacity-disabled); cursor: default; }
</style>
