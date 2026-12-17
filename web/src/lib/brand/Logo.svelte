<script lang="ts">
  // The enzimOS Server logo, painted in the text colour (ink on light
  // themes, paper on dark ones). The files are masks, so the large mark
  // drawing loads once and is cached.
  let { variant = "stacked", height }: { variant?: "stacked" | "horizontal"; height: number } = $props();
  // The lockups' aspect ratios, from their view boxes.
  const ratio = { stacked: 983 / 551.4, horizontal: 1234 / 192 };
</script>

<span
  class="logo {variant}"
  role="img"
  aria-label="enzimOS Server"
  style:width="{Math.round(height * ratio[variant])}px"
  style:height="{height}px"
></span>

<style>
  .logo {
    display: block;
    flex: none;
    background: var(--enz-brand-ink, currentColor);
    mask-repeat: no-repeat;
    mask-size: contain;
    mask-position: center;
  }
  .stacked { mask-image: url("./lockup-stacked.svg"); }
  .horizontal { mask-image: url("./lockup-horizontal.svg"); }
</style>
