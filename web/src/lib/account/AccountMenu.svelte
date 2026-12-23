<script lang="ts">
  import { t } from "../i18n";
  import { Icon, UserAvatar } from "../ui";

  let { name, onsignout }: { name: string; onsignout?: () => void } = $props();
</script>

<button type="button" class="account" aria-label="{t("nav-account")}: {name}" popovertarget="account-menu"><UserAvatar {name} size={24} /></button>
<!-- The browser closes a popover on Escape and on a click beside it. -->
<div class="menu" id="account-menu" popover="auto">
  <strong>{name}</strong>
  <button type="button" onclick={onsignout}><Icon name="log-out" />{t("sign-out")}</button>
</div>

<style>
  .account { display: grid; place-items: center; flex: none; padding: 2px; border: 0; border-radius: 50%; background: transparent; cursor: pointer; }
  .account:hover { background: var(--enz-overlay-pressed); }
  .account:focus-visible { outline: 2px solid var(--enz-accent); outline-offset: 1px; }
  .menu {
    position: fixed;
    inset: calc(var(--bar-height) + 4px) 8px auto auto;
    min-width: 200px;
    margin: 0;
    padding: var(--enz-space-3);
    border: var(--enz-stroke-hairline) solid var(--enz-border);
    border-radius: 12px;
    background: var(--enz-surface-elevated);
    color: var(--enz-text);
    box-shadow: var(--enz-elevation-4);
  }
  strong { display: block; padding: var(--enz-space-3) var(--enz-space-4); overflow-wrap: anywhere; font-weight: var(--enz-weight-semibold); }
  .menu button { display: flex; align-items: center; gap: var(--enz-space-4); width: 100%; min-height: 32px; padding: 0 var(--enz-space-4); border: 0; border-radius: 8px; background: transparent; color: inherit; font: inherit; text-align: start; cursor: pointer; }
  .menu button:hover { background: var(--enz-overlay-hover); }
  .menu button:focus-visible { outline: 2px solid var(--enz-accent); outline-offset: -2px; }
  @media (pointer: coarse), (max-width: 720px) { .menu button { min-height: 40px; } }
</style>
