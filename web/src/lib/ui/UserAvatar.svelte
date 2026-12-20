<script lang="ts">
  import { accountColor, accountInitials } from "../storage/shares";

  let {
    name,
    src = null,
    size = 24,
    label,
  }: {
    name: string;
    src?: string | null;
    size?: number;
    label?: string;
  } = $props();

  let broken = $state(false);
  $effect(() => {
    void src;
    broken = false;
  });

  const initials = $derived(accountInitials(name));
  const color = $derived(accountColor(name));
  const showImage = $derived(!!src && !broken);
</script>

<span
  class="avatar"
  style:--size={`${size}px`}
  style:--av={color}
  role={label ? "img" : undefined}
  aria-label={label}
  aria-hidden={label ? undefined : "true"}
  title={label ?? name}
>
  {#if showImage}
    <img src={src!} alt="" onerror={() => (broken = true)} />
  {:else}
    <span>{initials}</span>
  {/if}
</span>

<style>
  .avatar {
    display: inline-grid;
    place-items: center;
    width: var(--size);
    height: var(--size);
    border-radius: var(--enz-radius-full);
    background: var(--av, var(--enz-accent));
    color: #fff;
    font-size: calc(var(--size) * 0.42);
    font-weight: var(--enz-weight-bold);
    letter-spacing: 0.02em;
    overflow: hidden;
    flex: none;
    user-select: none;
  }
  img {
    width: 100%;
    height: 100%;
    object-fit: cover;
    display: block;
  }
</style>
