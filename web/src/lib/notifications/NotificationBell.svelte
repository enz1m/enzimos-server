<script lang="ts">
  import { onMount } from "svelte";
  import { relativeTime } from "../format";
  import { t } from "../i18n";
  import { Button, Icon } from "../ui";
  import { notificationActions } from "./actions.svelte";
  import { notificationsApi } from "./client";
  import {
    CATEGORY_ICON,
    parseTimestampSeconds,
    routeToPage,
    sortNotifications,
    type InboxNotification,
    type NotificationsClient,
  } from "./types";
  import { pollVisible } from "../poll";

  let {
    client = notificationsApi,
    onnavigate,
    initialOpen = false,
    refreshSignal = 0,
    onchanged,
  }: {
    client?: NotificationsClient;
    onnavigate?: (page: string) => void;
    initialOpen?: boolean;
    /** Increment to trigger a summary/list refresh (e.g. from SSE or Notifications page). */
    refreshSignal?: number;
    onchanged?: () => void;
  } = $props();

  let open = $state(false);
  let unread = $state(0);
  let pinnedCount = $state(0);
  let items = $state<InboxNotification[]>([]);
  let revision = 0;
  let loading = $state(false);
  let rootEl = $state<HTMLDivElement | null>(null);

  const pinnedItems = $derived(items.filter((n) => n.pinned && !n.dismissed));
  const recentItems = $derived(items.filter((n) => !n.pinned && !n.dismissed).slice(0, 6));
  const badgeLabel = $derived(unread > 99 ? "99+" : String(unread));
  const hasCritical = $derived(pinnedCount > 0 || pinnedItems.length > 0);

  async function refreshSummary() {
    const current = ++revision;
    try {
      const s = await client.summary();
      if (current !== revision) return;
      unread = s.unread;
      pinnedCount = s.pinned;
    } catch {
      // Keep last known counts if temporarily unreachable.
    }
  }

  async function loadPopover() {
    loading = true;
    const current = ++revision;
    try {
      const res = await client.list({ state: "active", limit: 20 });
      if (current !== revision) return;
      items = sortNotifications(res.items);
      unread = res.unread;
      pinnedCount = items.filter((n) => n.pinned && !n.dismissed).length;
    } catch {
      // Keep existing items on transient failure.
    } finally {
      if (current === revision) loading = false;
    }
  }

  function toggle() {
    open = !open;
  }

  const actions = notificationActions(() => client, () => {
    if (onchanged) onchanged();
    else void loadPopover();
  });

  async function handleActivate(item: InboxNotification) {
    if (!(await actions.read(item))) return;
    if (item.action?.route && onnavigate) {
      open = false;
      onnavigate(routeToPage(item.action.route));
    }
  }

  function openAll() {
    open = false;
    onnavigate?.("notifications");
  }

  function onWindowClick(e: MouseEvent) {
    if (open && rootEl && !rootEl.contains(e.target as Node)) {
      open = false;
    }
  }

  function onWindowKeydown(e: KeyboardEvent) {
    if (open && e.key === "Escape") open = false;
  }

  onMount(() => {
    open = initialOpen;
    // New notifications arrive over the event stream; this only picks up what
    // was read or resolved elsewhere.
    return pollVisible(() => (open ? loadPopover() : refreshSummary()), 120_000);
  });

  $effect(() => {
    void refreshSignal;
    if (open) void loadPopover();
    else void refreshSummary();
  });
</script>

<svelte:window onclick={onWindowClick} onkeydown={onWindowKeydown} />

<div class="bell-wrap" bind:this={rootEl}>
  <button
    type="button"
    class="bell-btn"
    class:active={open}
    aria-label={t("notifications-title")}
    aria-expanded={open}
    aria-haspopup="dialog"
    onclick={toggle}
  >
    <Icon name="bell" size={16} />
    {#if unread > 0}
      <span class="badge" class:critical={hasCritical} aria-label={t("notifications-unread-count", { count: unread })}>
        {badgeLabel}
      </span>
    {:else if hasCritical}
      <span class="dot-critical" aria-hidden="true"></span>
    {/if}
  </button>

  {#if open}
    <div class="popover" role="dialog" aria-label={t("notifications-title")}>
      <div class="pop-head">
        <div class="pop-title-group">
          <span class="pop-title">{t("notifications-title")}</span>
          {#if unread > 0}
            <span class="pop-unread">{t("notifications-unread-badge", { count: unread })}</span>
          {/if}
        </div>
        {#if unread > 0}
          <button type="button" class="text-btn" onclick={() => actions.readAll()}>
            {t("notifications-mark-read")}
          </button>
        {/if}
      </div>

      {#if actions.error}<p class="action-error" role="alert">{actions.error}</p>{/if}
      <div class="pop-body">
        {#if loading && items.length === 0}
          <div class="empty">{t("loading")}</div>
        {:else if pinnedItems.length === 0 && recentItems.length === 0}
          <div class="empty">
            <span class="empty-icon"><Icon name="circle-check" size={20} /></span>
            <span>{t("notifications-all-clear")}</span>
          </div>
        {:else}
          {#if pinnedItems.length > 0}
            <div class="group-label pinned-label">
              <Icon name="triangle-alert" size={12} />
              <span>{t("notifications-pinned-heading")}</span>
            </div>
            <div class="group-list pinned-list">
              {#each pinnedItems as item (item.id)}
                <div
                  class="item pinned"
                  class:unread={!item.read}
                  class:critical={item.severity === "critical"}
                  class:warning={item.severity === "warning"}
                  role="button"
                  tabindex="0"
                  onclick={() => handleActivate(item)}
                  onkeydown={(e) => { if (e.key === "Enter" || e.key === " ") { e.preventDefault(); void handleActivate(item); } }}
                >
                  <span class="item-icon" class:critical={item.severity === "critical"} class:warning={item.severity === "warning"}>
                    <Icon name={CATEGORY_ICON[item.category]} size={15} />
                  </span>
                  <div class="item-copy">
                    <div class="item-top">
                      <span class="item-title">{item.title}</span>
                      {#if !item.read}<span class="unread-dot" aria-hidden="true"></span>{/if}
                    </div>
                    <p class="item-body">{item.body}</p>
                    <div class="item-meta">
                      <span>{relativeTime(parseTimestampSeconds(item.created_at))}</span>
                      {#if item.action}
                        <span class="item-link">{item.action.label} ›</span>
                      {/if}
                    </div>
                  </div>
                  <button
                    type="button"
                    class="dismiss-btn"
                    aria-label={t("notifications-dismiss", { title: item.title })}
                    title={t("notifications-dismiss-short")}
                    onclick={(e) => { e.stopPropagation(); void actions.dismiss(item); }}
                  >
                    <Icon name="x" size={13} />
                  </button>
                </div>
              {/each}
            </div>
          {/if}

          {#if recentItems.length > 0}
            {#if pinnedItems.length > 0}
              <div class="group-label">{t("notifications-recent-heading")}</div>
            {/if}
            <div class="group-list">
              {#each recentItems as item (item.id)}
                <div
                  class="item"
                  class:unread={!item.read}
                  role="button"
                  tabindex="0"
                  onclick={() => handleActivate(item)}
                  onkeydown={(e) => { if (e.key === "Enter" || e.key === " ") { e.preventDefault(); void handleActivate(item); } }}
                >
                  <span class="item-icon" class:warning={item.severity === "warning"} class:critical={item.severity === "critical"}>
                    <Icon name={CATEGORY_ICON[item.category]} size={15} />
                  </span>
                  <div class="item-copy">
                    <div class="item-top">
                      <span class="item-title">{item.title}</span>
                      {#if !item.read}<span class="unread-dot" aria-hidden="true"></span>{/if}
                    </div>
                    <p class="item-body">{item.body}</p>
                    <div class="item-meta">
                      <span>{relativeTime(parseTimestampSeconds(item.created_at))}</span>
                      {#if item.action}
                        <span class="item-link">{item.action.label} ›</span>
                      {/if}
                    </div>
                  </div>
                  <button
                    type="button"
                    class="dismiss-btn"
                    aria-label={t("notifications-dismiss", { title: item.title })}
                    title={t("notifications-dismiss-short")}
                    onclick={(e) => { e.stopPropagation(); void actions.dismiss(item); }}
                  >
                    <Icon name="x" size={13} />
                  </button>
                </div>
              {/each}
            </div>
          {/if}
        {/if}
      </div>

      <div class="pop-foot">
        <Button variant="ghost" onclick={openAll}>{t("notifications-see-all")}</Button>
      </div>
    </div>
  {/if}
</div>

<style>
  .action-error {
    color: var(--enz-tone-error-fg);
    margin: var(--enz-space-3);
    overflow-wrap: anywhere;
  }

  .bell-wrap {
    position: relative;
    display: inline-flex;
    align-items: center;
    margin-inline-end: var(--enz-space-5);
  }
  .bell-btn {
    position: relative;
    display: inline-grid;
    place-items: center;
    width: var(--enz-control-height);
    height: var(--enz-control-height);
    padding: 0;
    border: 0;
    border-radius: var(--enz-shape-button);
    background: transparent;
    color: var(--enz-text);
    cursor: pointer;
    transition: background var(--enz-motion-fast) ease;
  }
  .bell-btn:hover,
  .bell-btn.active {
    background: var(--enz-overlay-hover);
  }
  .bell-btn:active {
    background: var(--enz-overlay-pressed);
  }
  .badge {
    position: absolute;
    top: -1px;
    inset-inline-start: 17px;
    min-width: 16px;
    height: 16px;
    padding: 0 4px;
    border-radius: var(--enz-radius-full);
    background: var(--enz-accent-filled);
    color: var(--enz-accent-filled-ink);
    font-size: 10px;
    font-weight: var(--enz-weight-bold);
    line-height: 16px;
    text-align: center;
    box-shadow: 0 0 0 2px var(--enz-background);
  }
  .badge.critical {
    background: var(--enz-danger);
    color: #ffffff;
  }
  .dot-critical {
    position: absolute;
    top: 6px;
    right: 6px;
    width: 7px;
    height: 7px;
    border-radius: 50%;
    background: var(--enz-danger);
    box-shadow: 0 0 0 2px var(--enz-background);
  }

  .popover {
    position: absolute;
    top: calc(100% + 8px);
    right: 0;
    width: min(390px, calc(100vw - 24px));
    max-height: min(560px, calc(100vh - 80px));
    display: flex;
    flex-direction: column;
    background: var(--enz-surface);
    border: var(--enz-stroke-hairline) solid var(--enz-border);
    border-radius: var(--enz-shape-popover);
    box-shadow: var(--enz-elevation-4);
    z-index: 40;
    overflow: hidden;
  }

  .pop-head {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: var(--enz-space-4);
    padding: var(--enz-space-5) var(--enz-space-6);
    border-bottom: var(--enz-stroke-hairline) solid var(--enz-border);
  }
  .pop-title-group {
    display: flex;
    align-items: center;
    gap: var(--enz-space-3);
  }
  .pop-title {
    font-size: var(--enz-text-section);
    font-weight: var(--enz-weight-semibold);
  }
  .pop-unread {
    padding: 1px 7px;
    border-radius: var(--enz-radius-full);
    background: var(--enz-accent-soft);
    color: var(--enz-accent-ink-on-soft);
    font-size: var(--enz-text-label);
    font-weight: var(--enz-weight-semibold);
  }
  .text-btn {
    border: 0;
    background: transparent;
    color: var(--enz-accent);
    font-size: var(--enz-text-footnote);
    font-weight: var(--enz-weight-medium);
    cursor: pointer;
    padding: 2px 4px;
    border-radius: var(--enz-radius-sm);
  }
  .text-btn:hover {
    background: var(--enz-overlay-hover);
  }

  .pop-body {
    overflow-y: auto;
    flex: 1;
    padding: var(--enz-space-3);
    display: flex;
    flex-direction: column;
    gap: var(--enz-space-2);
  }

  .group-label {
    display: flex;
    align-items: center;
    gap: var(--enz-space-2);
    padding: var(--enz-space-2) var(--enz-space-3) var(--enz-space-1);
    font-size: var(--enz-text-label);
    font-weight: var(--enz-weight-semibold);
    text-transform: uppercase;
    letter-spacing: 0.04em;
    color: var(--enz-text-muted);
  }
  .group-label.pinned-label {
    color: var(--enz-tone-error-fg);
  }

  .group-list {
    display: flex;
    flex-direction: column;
    gap: var(--enz-space-1);
  }

  .item {
    display: flex;
    align-items: flex-start;
    gap: var(--enz-space-4);
    padding: var(--enz-space-4) var(--enz-space-4);
    border-radius: var(--enz-radius-lg);
    border: var(--enz-stroke-hairline) solid transparent;
    cursor: pointer;
    transition: background var(--enz-motion-fast) ease;
    text-align: left;
  }
  .item:hover {
    background: var(--enz-overlay-hover);
  }
  .item.pinned.critical {
    background: var(--enz-danger-soft);
    border-color: color-mix(in srgb, var(--enz-danger) 28%, transparent);
  }
  .item.pinned.warning {
    background: var(--enz-warning-soft);
    border-color: color-mix(in srgb, var(--enz-warning) 28%, transparent);
  }
  .item.pinned:hover {
    filter: brightness(0.98);
  }

  .item-icon {
    flex: none;
    width: 28px;
    height: 28px;
    border-radius: var(--enz-radius-md);
    display: grid;
    place-items: center;
    background: var(--enz-surface-alt);
    color: var(--enz-text-muted);
    margin-top: 1px;
  }
  .item-icon.critical {
    background: color-mix(in srgb, var(--enz-danger) 16%, transparent);
    color: var(--enz-tone-error-fg);
  }
  .item-icon.warning {
    background: color-mix(in srgb, var(--enz-warning) 16%, transparent);
    color: var(--enz-tone-warning-fg);
  }

  .item-copy {
    flex: 1;
    min-width: 0;
    display: flex;
    flex-direction: column;
    gap: 2px;
  }
  .item-top {
    display: flex;
    align-items: center;
    gap: var(--enz-space-2);
  }
  .item-title {
    font-size: var(--enz-text-body);
    font-weight: var(--enz-weight-medium);
    color: var(--enz-text);
    line-height: 1.3;
  }
  .item.unread .item-title,
  .item.pinned .item-title {
    font-weight: var(--enz-weight-semibold);
  }
  .unread-dot {
    flex: none;
    width: 7px;
    height: 7px;
    border-radius: 50%;
    background: var(--enz-accent);
  }
  .item-body {
    margin: 0;
    font-size: var(--enz-text-footnote);
    color: var(--enz-text-muted);
    line-height: 1.35;
    display: -webkit-box;
    -webkit-line-clamp: 2;
    line-clamp: 2;
    -webkit-box-orient: vertical;
    overflow: hidden;
  }
  .item-meta {
    display: flex;
    align-items: center;
    gap: var(--enz-space-3);
    margin-top: 2px;
    font-size: var(--enz-text-label);
    color: var(--enz-text-subtle);
  }
  .item-link {
    color: var(--enz-accent);
    font-weight: var(--enz-weight-medium);
  }

  .dismiss-btn {
    flex: none;
    width: 24px;
    height: 24px;
    border: 0;
    border-radius: var(--enz-radius-full);
    background: transparent;
    color: var(--enz-text-muted);
    display: grid;
    place-items: center;
    cursor: pointer;
    opacity: 0.75;
    transition: background var(--enz-motion-fast) ease, opacity var(--enz-motion-fast) ease;
  }
  .dismiss-btn:hover {
    opacity: 1;
    background: var(--enz-overlay-hover);
    color: var(--enz-text);
  }

  .empty {
    display: flex;
    flex-direction: column;
    align-items: center;
    justify-content: center;
    gap: var(--enz-space-3);
    padding: var(--enz-space-10) var(--enz-space-6);
    color: var(--enz-text-muted);
    text-align: center;
  }
  .empty-icon {
    color: var(--enz-tone-success-fg);
  }

  .pop-foot {
    display: flex;
    justify-content: center;
    padding: var(--enz-space-3);
    border-top: var(--enz-stroke-hairline) solid var(--enz-border);
    background: var(--enz-surface-elevated);
  }

  @media (max-width: 520px) {
    .popover {
      position: fixed;
      top: calc(var(--enz-toolbar-height) + 4px);
      right: 12px;
      left: 12px;
      width: auto;
    }
  }
</style>
