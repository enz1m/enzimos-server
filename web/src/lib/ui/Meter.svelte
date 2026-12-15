<script lang="ts">
  type Tone = "accent" | "success" | "warning" | "error";
  let { value, max = 1, label, tone = "accent" }: { value: number; max?: number; label: string; tone?: Tone } = $props();
  const fraction = $derived(Math.max(0, Math.min(1, max > 0 ? value / max : 0)));
</script>

<div class="meter" role="meter" aria-label={label} aria-valuemin={0} aria-valuemax={max} aria-valuenow={value}>
  <span class="fill {tone}" style:width="{fraction * 100}%"></span>
</div>

<style>
  .meter { height: 6px; border-radius: var(--enz-radius-full); background: var(--enz-surface-alt); overflow: hidden; }
  .fill { display: block; height: 100%; border-radius: inherit; transition: width var(--enz-motion-slow) ease; }
  .accent { background: var(--enz-accent); }
  .success { background: var(--enz-success); }
  .warning { background: var(--enz-warning); }
  .error { background: var(--enz-danger); }
</style>
