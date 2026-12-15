<script lang="ts">
  let {
    checked = $bindable(false),
    label,
    size = "md",
    disabled = false,
    onchange,
  }: {
    checked?: boolean;
    label: string;
    /** `md` 40 x 22; `row` 42 x 24, the size enzUI uses inside preference rows. */
    size?: "md" | "row";
    disabled?: boolean;
    onchange?: (checked: boolean) => void;
  } = $props();

  function toggle() {
    checked = !checked;
    onchange?.(checked);
  }
</script>

<button class="switch {size}" class:on={checked} type="button" role="switch" aria-checked={checked} aria-label={label} {disabled} onclick={toggle}>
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
    background: var(--enz-switch-off);
    cursor: pointer;
    transition: background var(--enz-motion-normal) ease;
    --thumb: 18px;
  }
  .switch:hover { background: var(--enz-switch-off-hover); }
  .switch.row { width: 42px; height: 24px; --thumb: 20px; }
  .switch.on { background: var(--enz-switch-on); }
  .switch.on:hover { background: var(--enz-switch-on-hover); }
  .thumb {
    position: absolute;
    top: 2px;
    left: 2px;
    width: var(--thumb);
    height: var(--thumb);
    border-radius: 50%;
    background: var(--enz-switch-thumb);
    box-shadow: 0 1px 2px rgb(0 0 0 / 0.18);
    transition: transform var(--enz-motion-normal) ease;
  }
  .on .thumb { transform: translateX(18px); }
  .switch:disabled { opacity: var(--enz-opacity-disabled); cursor: default; }
</style>
