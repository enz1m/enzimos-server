<script lang="ts">
  // One of several big answers to a question.
  import { t } from "../i18n";
  import { Badge, Icon } from "../ui";

  let { picked = $bindable(), value, name, icon, title, text, suggested = false, disabled = false }: { picked: string; value: string; name: string; icon: string; title: string; text: string; suggested?: boolean; disabled?: boolean } = $props();
</script>

<label class="choice" class:chosen={picked === value} class:disabled>
  <Icon name={icon} size={20} />
  <span class="text"><b>{title}</b><small>{text}</small></span>
  {#if suggested}<Badge tone="accent">{t("backup-setup-suggested")}</Badge>{/if}
  <input type="radio" {name} {value} {disabled} checked={picked === value} onchange={() => (picked = value)} />
</label>

<style>
  .choice { display: flex; align-items: center; gap: 14px; padding: 12px 14px; border: 1px solid var(--enz-border-strong); border-radius: var(--enz-shape-card); text-align: start; cursor: pointer; }
  .choice.chosen { border-color: var(--enz-accent); box-shadow: 0 0 0 1px var(--enz-accent); }
  .choice.disabled { opacity: 0.55; cursor: default; }
  .choice:focus-within:has(:focus-visible) { outline: 2px solid var(--enz-focus-ring); outline-offset: 2px; }
  .choice input { width: 16px; height: 16px; margin: 0; accent-color: var(--enz-accent); }
  .text { flex: 1; display: grid; gap: 2px; min-width: 0; overflow-wrap: anywhere; }
  b { color: var(--enz-text); }
  small { color: var(--enz-text-muted); font-size: var(--enz-text-footnote); }
</style>
