<script lang="ts">
  // One rule picks the layout, so every dialog of a kind looks the same:
  // - `icon` alone: a question or a short form. A large icon, one sentence, wide buttons.
  // - `icon` with `facts` or `steps`: a change with several steps or many details. The
  //   left half keeps showing what it is about, the right half holds what to decide.
  // - no `icon`: something to look at, such as a file, a log or an app's page.
  // For a plain yes or no, use Question, which fills this in.
  import { tick, type Snippet } from "svelte";
  import Icon from "./Icon.svelte";

  let {
    open = $bindable(false),
    title,
    children,
    actions,
    dismissible = true,
    wide = false,
    size,
    heading,
    icon,
    mark,
    facts = [],
    steps = [],
    step = 0,
  }: {
    open?: boolean;
    title: string;
    children: Snippet;
    actions?: Snippet;
    /** False while something runs that must not be walked away from, or shows a secret once. */
    dismissible?: boolean;
    /** The medium width, for reviews with lists. */
    wide?: boolean;
    /** Optional explicit width: sm (default), md (wide), or lg (740px). */
    size?: "sm" | "md" | "lg";
    /** Replaces the plain title, such as with an app's tile beside it. */
    heading?: Snippet;
    icon?: string;
    /** Stands where the icon would, such as an app's tile, at the given size. */
    mark?: Snippet<[size: number]>;
    /** What the change is about, such as the pool and the disk. */
    facts?: { label: string; value: string; /** Left out where space is short. */ minor?: boolean }[];
    /** The names of the steps, and the index of the current one. */
    steps?: string[];
    step?: number;
  } = $props();
  const halves = $derived(!!(icon || mark) && (facts.length > 0 || steps.length > 0));
  let element: HTMLDialogElement | undefined = $state();

  // The browser focuses the first control. A marked one is meant instead, and a
  // dialog that only offers something destructive starts on its way out. A body that
  // scrolls would take the focus before its own controls, and so would the first of
  // several choices when another one is chosen.
  function placeFocus() {
    if (!element?.open) return;
    const actions = element.querySelector(":scope > .main > .actions");
    const wayOut = actions?.querySelector(".destructive") && !actions.querySelector(".primary")
      ? actions.querySelector<HTMLElement>("button:not(.destructive, :disabled)")
      : null;
    const body = element.querySelector<HTMLElement>(":scope > .main > .body");
    const focused = document.activeElement as HTMLElement | null;
    const first = body?.contains(focused) && focused!.tabIndex < 0
      ? body.querySelector<HTMLElement>("a[href], button:not(:disabled, [tabindex='-1']), input:not(:disabled), select:not(:disabled), textarea:not(:disabled), summary, [tabindex='0']")
      : null;
    (element.querySelector<HTMLElement>("[data-autofocus]") ?? wayOut ?? first)?.focus();
  }

  $effect(() => {
    if (!element) return;
    if (open && !element.open) {
      element.showModal();
      const landed = document.activeElement;
      // Forms fill in their values as they open, so look once those are shown.
      void tick().then(() => {
        if (document.activeElement === landed || !landed?.isConnected) placeFocus();
      });
    }
    if (!open && element.open) element.close();
    return () => {
      if (element?.open) element.close();
    };
  });
</script>

<!-- Browsers close on a second Escape even when `cancel` is prevented. On the
     window, because focus can be outside the dialog after its content changed. -->
<svelte:window onkeydown={(e) => {
  if (open && !dismissible && e.key === "Escape") e.preventDefault();
}} />

<dialog
  bind:this={element}
  class:wide={wide || size === "md"}
  class:large={size === "lg"}
  class:question={!!(icon || mark) && !halves}
  class:halves
  onclose={() => (open = false)}
  oncancel={(e) => {
    if (!dismissible) e.preventDefault();
  }}
  aria-label={title}
>
  {#if halves}
    <div class="about">
      {#if mark}{@render mark(40)}{:else}<span class="badge"><Icon name={icon!} size={20} /></span>{/if}
      {#if steps.length}
        <ol>
          {#each steps as name, i (i)}
            <li class:current={i === step} class:done={i < step} aria-current={i === step ? "step" : undefined}>
              <span class="number">{#if i < step}<Icon name="check" size={12} />{:else}{i + 1}{/if}</span><span class="name">{name}</span>
            </li>
          {/each}
        </ol>
      {/if}
      {#if facts.length}
        <dl>{#each facts as fact (fact.label)}<div class:minor={fact.minor}><dt>{fact.label}</dt><dd>{fact.value}</dd></div>{/each}</dl>
      {/if}
    </div>
  {/if}
  <div class="main">
    {#if mark && !halves}<span class="mark">{@render mark(54)}</span>{:else if icon && !halves}<span class="badge"><Icon name={icon} size={26} /></span>{/if}
    {#if heading}<div class="heading">{@render heading()}</div>{:else}<h2>{title}</h2>{/if}
    <div class="body">{@render children()}</div>
    {#if actions}<div class="actions">{@render actions()}</div>{/if}
  </div>
</dialog>

<style>
  dialog {
    width: min(var(--enz-dialog-width-sm), calc(100vw - 32px));
    max-height: calc(100dvh - 32px);
    padding: 0;
    overflow: hidden;
    border: var(--enz-stroke-hairline) solid var(--enz-border);
    border-radius: var(--enz-shape-dialog);
    background: var(--enz-surface-elevated);
    color: var(--enz-text);
    box-shadow: var(--enz-elevation-4);
  }
  /* The title and the buttons stay in view; only the body scrolls. */
  dialog[open] { display: flex; }
  .main { display: flex; flex: 1; flex-direction: column; min-width: 0; min-height: 0; }
  dialog.wide { width: min(var(--enz-dialog-width-md, 460px), calc(100vw - 32px)); }
  dialog.large { width: min(740px, calc(100vw - 32px)); }
  .heading { flex: none; padding: var(--enz-space-10) var(--enz-space-10) calc(var(--enz-space-6) - 2px); }
  .heading :global(h2) { margin: 0; padding: 0; }
  dialog::backdrop { background: var(--enz-overlay); }
  h2 { flex: none; margin: 0; padding: var(--enz-space-10) var(--enz-space-10) calc(var(--enz-space-4) - 2px); overflow-wrap: anywhere; font-size: var(--enz-text-title3); font-weight: var(--enz-weight-semibold); }
  /* A line shows at an edge with more content behind it: the local layers scroll
     along and cover it at the very top and bottom, with room for the rounding of scaled screens. */
  .body {
    min-height: 0;
    padding: 4px var(--enz-space-10);
    overflow-y: auto;
    color: var(--enz-text-muted);
    background:
      linear-gradient(var(--enz-surface-elevated), var(--enz-surface-elevated)) top / 100% 4px local,
      linear-gradient(var(--enz-surface-elevated), var(--enz-surface-elevated)) bottom / 100% 4px local,
      linear-gradient(var(--enz-border), var(--enz-border)) left 0 top 1px / 100% 1px,
      linear-gradient(var(--enz-border), var(--enz-border)) left 0 bottom 1px / 100% 1px;
    background-repeat: no-repeat;
  }
  .body :global(:where(p:first-child)) { margin-top: 0; }
  .body :global(:where(p:last-child)) { margin-bottom: 0; }
  .body:focus-visible { outline-offset: -2px; }
  .body:last-child { padding-bottom: var(--enz-space-10); }
  .actions { display: flex; flex-wrap: wrap; justify-content: flex-end; gap: var(--enz-space-4); flex: none; padding: calc(var(--enz-space-8) - 2px) var(--enz-space-10) var(--enz-space-10); }

  .badge { display: grid; flex: none; place-items: center; background: var(--enz-accent-soft); color: var(--enz-accent-ink-on-soft); }
  /* The icon turns red with the button that removes or erases something. */
  dialog:has(.actions :global(.destructive)) .badge { background: var(--enz-danger-soft); color: var(--enz-tone-error-fg); }

  dialog.question { width: min(400px, calc(100vw - 32px)); border-radius: 26px; }
  .question .badge { width: 54px; height: 54px; margin: 24px auto 0; border-radius: 50%; }
  .mark { flex: none; margin: 24px auto 0; }
  .question h2 { padding: 14px 24px 6px; text-align: center; }
  .question .body { padding-inline: 24px; text-align: center; }
  /* Sentences stand in the middle; lists, fields and notes read from the left. */
  .question .body :global(:is(ul, ol, dl, label, pre, details, .note, .field, .row, .line, p:has(> svg))) { text-align: start; }
  .question .body :global(:is(summary, .buttons)) { justify-content: center; margin-inline: auto; text-align: center; }
  /* What a plan only states is the question's sentence; its warnings keep their box. */
  .question .body :global(.note.safe) { justify-content: center; padding: 0; background: none; color: var(--enz-text-muted); text-align: center; }
  .question .body :global(.note.safe .icon) { display: none; }
  .question .actions { padding: 18px 24px 24px; }
  .question .actions :global(.button) { flex: 1 1 0; min-width: fit-content; height: 36px; }

  dialog.halves { width: min(720px, calc(100vw - 32px)); min-height: min(300px, calc(100dvh - 32px)); }
  .halves .body { flex: 1; }
  .about { display: flex; flex: none; flex-direction: column; gap: 20px; width: 210px; padding: var(--enz-space-10) 20px; overflow-y: auto; background: var(--enz-surface-alt); }
  .about .badge { width: 40px; height: 40px; border-radius: 11px; }
  .about dl, .about ol { display: flex; flex-direction: column; margin: 0; padding: 0; list-style: none; }
  .about dl { gap: 10px; }
  .about ol { gap: 12px; }
  .about dt { font-size: var(--enz-text-label); color: var(--enz-text-muted); }
  .about dd { margin: 0; overflow-wrap: anywhere; font-weight: var(--enz-weight-semibold); }
  .about li { display: flex; align-items: center; gap: 8px; color: var(--enz-text-muted); }
  .about .current { color: var(--enz-text); font-weight: var(--enz-weight-semibold); }
  .number { display: grid; flex: none; place-items: center; width: 20px; height: 20px; border-radius: 50%; background: var(--enz-surface-selected); color: var(--enz-text); font-size: var(--enz-text-label); font-weight: var(--enz-weight-semibold); }
  .current .number, .done .number { background: var(--enz-accent-filled); color: var(--enz-accent-filled-ink); }
  @media (max-width: 720px) {
    dialog.halves[open] { flex-direction: column; min-height: 0; }
    .about { flex-flow: row wrap; align-items: center; gap: 10px 14px; width: auto; padding: 14px var(--enz-space-10); overflow: hidden; }
    .about dl { flex: 1; flex-flow: row wrap; gap: 2px 16px; min-width: 0; }
    .about .minor { display: none; }
    .about ol { flex-direction: row; gap: 8px; }
    .about ol + dl { flex-basis: 100%; }
    /* Only the current step keeps its name in view; all of them are still read out. */
    .about li:not(.current) .name { position: absolute; width: 1px; height: 1px; overflow: hidden; clip-path: inset(50%); }
  }
</style>
