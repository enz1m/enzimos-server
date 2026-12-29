<script lang="ts">
  import { request } from "../lib/api/client";
  import { describe } from "../lib/errors";
  import { relativeTime } from "../lib/format";
  import { t } from "../lib/i18n";
  import ActivityList from "../lib/notifications/ActivityList.svelte";
  import type { ActivityEntry } from "../lib/overview/activity";
  import { notificationActions } from "../lib/notifications/actions.svelte";
  import { notificationsApi } from "../lib/notifications/client";
  import {
    CATEGORY_ICON,
    groupByCategory,
    parseTimestampSeconds,
    routeToPage,
    type InboxNotification,
    type NotificationSeverity,
    type NotificationStateFilter,
    type NotificationsClient,
  } from "../lib/notifications/types";
  import { Badge, Button, Icon, Question, Segmented } from "../lib/ui";

  let {
    admin = false,
    activity = false,
    loadActivity,
    refreshSignal = 0,
    client = notificationsApi,
    onnavigate,
    onchanged,
  }: {
    /** Only administrators see the activity. */
    admin?: boolean;
    activity?: boolean;
    loadActivity?: () => Promise<ActivityEntry[]>;
    refreshSignal?: number;
    client?: NotificationsClient;
    onnavigate?: (page: string) => void;
    onchanged?: () => void;
  } = $props();

  const log = $derived(activity && admin);
  let stateFilter = $state<NotificationStateFilter>("active");
  let severityFilter = $state<"all" | NotificationSeverity>("all");
  let items = $state<InboxNotification[]>([]);
  let unread = $state(0);
  let revision = 0;
  let loading = $state(true);
  let error = $state("");

  async function load(filter: NotificationStateFilter = stateFilter) {
    const current = ++revision;
    loading = true;
    error = "";
    try {
      const res = await client.list({ state: filter, limit: 100 });
      if (current !== revision) return;
      items = res.items;
      unread = res.unread;
    } catch (e) {
      if (current === revision) error = describe(e);
    } finally {
      if (current === revision) loading = false;
    }
  }

  $effect(() => {
    void refreshSignal;
    const f = stateFilter;
    void load(f);
  });

  const visibleItems = $derived(
    severityFilter === "all" ? items : items.filter((n) => n.severity === severityFilter),
  );
  const groups = $derived(groupByCategory(visibleItems));
  const pinnedTotal = $derived(items.filter((n) => n.pinned && !n.dismissed).length);

  const severityTone = (s: NotificationSeverity) =>
    s === "critical" ? "error" : s === "warning" ? "warning" : "neutral";

  const actions = notificationActions(() => client, () => {
    if (onchanged) onchanged();
    else void load();
  });

  async function handleAction(item: InboxNotification) {
    if (!(await actions.read(item))) return;
    if (item.action?.route && onnavigate) {
      onnavigate(routeToPage(item.action.route));
    } else if (item.category === "backups") {
      onnavigate?.("snapshots");
    }
  }

  let forgetting = $state<InboxNotification | null>(null);
  let forgetOpen = $state(false);
  let forgetBusy = $state(false);
  let forgetError = $state("");

  function askForget(item: InboxNotification) {
    forgetting = item;
    forgetError = "";
    forgetOpen = true;
  }

  async function forgetDisk() {
    if (!forgetting?.missing_disk || forgetBusy) return;
    forgetBusy = true;
    forgetError = "";
    try {
      await request<unknown>("POST", `/disks/${encodeURIComponent(forgetting.missing_disk)}/forget`, {});
      forgetOpen = false;
      if (onchanged) onchanged();
      else void load();
    } catch (e) {
      forgetError = describe(e);
    } finally {
      forgetBusy = false;
    }
  }

  const stateOptions = [
    { value: "active", label: t("notifications-filter-active") },
    { value: "all", label: t("notifications-filter-all") },
  ];

  const severityOptions: Array<{ value: "all" | NotificationSeverity; label: string }> = [
    { value: "all", label: t("notifications-severity-all") },
    { value: "critical", label: t("notifications-severity-critical") },
    { value: "warning", label: t("notifications-severity-warning") },
    { value: "info", label: t("notifications-severity-info") },
  ];
</script>

<div class="notif-page">
  <header class="page-head">
    <div class="head-left">
      <div class="title-row">
        <h1>{t("notifications-title")}</h1>
        {#if pinnedTotal > 0}
          <Badge tone="error">{t("notifications-pinned-count", { count: pinnedTotal })}</Badge>
        {/if}
        {#if unread > 0}
          <Badge tone="accent">{t("notifications-unread-badge", { count: unread })}</Badge>
        {/if}
      </div>
      <p class="subtitle">{t(log ? "notifications-activity-subtitle" : "notifications-page-subtitle")}</p>
    </div>

    {#if !log}<div class="head-controls">
      <Segmented
        label={t("notifications-filter-state")}
        options={stateOptions}
        bind:value={stateFilter}
      />
      {#if unread > 0}
        <Button icon="check-check" onclick={() => actions.readAll()}>{t("notifications-mark-read")}</Button>
      {/if}
    </div>{/if}
  </header>

  {#if admin}
    <Segmented
      label={t("notifications-title")}
      options={[
        { value: "notifications", label: t("notifications-title"), icon: "bell" },
        { value: "activity", label: t("notifications-activity"), icon: "history" },
      ]}
      bind:value={() => (log ? "activity" : "notifications"), (page) => onnavigate?.(page)}
    />
  {/if}

  {#if log}
    <ActivityList {onnavigate} load={loadActivity} />
  {:else}
  <div class="filter-bar" role="toolbar" aria-label={t("notifications-filter-severity")}>
    <div class="sev-pills">
      {#each severityOptions as opt (opt.value)}
        <button
          type="button"
          class="sev-pill"
          class:active={severityFilter === opt.value}
          onclick={() => (severityFilter = opt.value)}
        >
          {opt.label}
        </button>
      {/each}
    </div>
    <span class="total-meta">
      {t("notifications-showing-count", { count: visibleItems.length })}
    </span>
  </div>

  {#if actions.error}<p class="action-error" role="alert">{actions.error}</p>{/if}
  {#if error}
    <div class="state-card">
      <Icon name="triangle-alert" size={20} />
      <span>{error}</span>
      <Button onclick={() => load(stateFilter)}>{t("startup-retry")}</Button>
    </div>
  {:else if loading && items.length === 0}
    <div class="state-card muted">{t("loading")}</div>
  {:else if groups.length === 0}
    <div class="state-card">
      <span class="ok-icon"><Icon name="circle-check" size={24} /></span>
      <strong>{t("notifications-all-clear")}</strong>
      <p>{t("notifications-empty")}</p>
    </div>
  {:else}
    <div class="categories" class:single={groups.length === 1}>
      {#each groups as group (group.category)}
        <section class="cat-section">
          <div class="cat-head">
            <div class="cat-title">
              <span class="cat-icon" class:has-pinned={group.hasPinned}>
                <Icon name={CATEGORY_ICON[group.category]} size={16} />
              </span>
              <h2>{t(`notifications-cat-${group.category}`)}</h2>
              <span class="cat-count">{group.items.length}</span>
            </div>
          </div>

          <div class="card-grid">
            {#each group.items as item (item.id)}
              <article
                class="notif-card"
                class:unread={!item.read && !item.dismissed}
                class:pinned={item.pinned && !item.dismissed}
                class:critical={item.severity === "critical"}
                class:warning={item.severity === "warning"}
                class:dismissed={item.dismissed}
              >
                <div class="card-top">
                  <div class="card-badges">
                    <Badge tone={severityTone(item.severity)}>
                      {t(`notifications-severity-${item.severity}`)}
                    </Badge>
                    {#if item.pinned && !item.dismissed}
                      <span class="pinned-tag">{t("notifications-pinned-tag")}</span>
                    {/if}
                    {#if item.dismissed}
                      <Badge tone="neutral">{t("notifications-dismissed-tag")}</Badge>
                    {:else if !item.read}
                      <span class="unread-dot" title={t("notification-unread")}></span>
                    {/if}
                  </div>
                  <time class="card-time" datetime={item.created_at}>
                    {relativeTime(parseTimestampSeconds(item.created_at))}
                  </time>
                </div>

                <h3 class="card-title">{item.title}</h3>
                {#if item.body}
                  <p class="card-body">{item.body}</p>
                {/if}

                {#if item.source}
                  <div class="source-chip">
                    <span class="source-kind">{item.source.kind}</span>
                    <span class="source-sep">·</span>
                    <span class="source-name">{item.source.name}</span>
                  </div>
                {/if}

                <div class="card-foot">
                  <div class="foot-left">
                    {#if item.action}
                      <Button target={item.title} onclick={() => handleAction(item)}>
                        {item.action.label}
                      </Button>
                    {:else if item.category === "backups" && onnavigate}
                      <Button target={item.title} onclick={() => handleAction(item)}>{t("nav-snapshots")}</Button>
                    {/if}
                    {#if item.missing_disk}
                      <Button target={item.title} onclick={() => askForget(item)}>{t("disk-forget")}</Button>
                    {/if}
                    {#if !item.read && !item.dismissed}
                      <Button target={item.title} variant="ghost" onclick={() => actions.read(item)}>
                        {t("notifications-mark-one-read")}
                      </Button>
                    {/if}
                  </div>
                  {#if !item.dismissed}
                    <button
                      type="button"
                      class="card-dismiss"
                      aria-label={t("notifications-dismiss", { title: item.title })}
                      onclick={() => actions.dismiss(item)}
                    >
                      <Icon name="x" size={14} />
                      <span>{t("notifications-dismiss-short")}</span>
                    </button>
                  {/if}
                </div>
              </article>
            {/each}
          </div>
        </section>
      {/each}
    </div>
  {/if}
  {/if}
</div>

<Question
  bind:open={forgetOpen}
  icon="hard-drive"
  title={t("disk-forget-title")}
  text={t("disk-forget-body")}
  confirm={t("disk-forget")}
  destructive
  busy={forgetBusy}
  error={forgetError}
  onconfirm={forgetDisk}
>
  <strong>{forgetting?.title}</strong>
</Question>

<style>

  .action-error {
    color: var(--enz-tone-error-fg);
    margin: var(--enz-space-3);
    overflow-wrap: anywhere;
  }

  .notif-page {
    display: flex;
    flex-direction: column;
    gap: var(--enz-space-8);
    width: 100%;
  }

  .page-head {
    display: flex;
    align-items: flex-end;
    justify-content: space-between;
    flex-wrap: wrap;
    gap: var(--enz-space-6);
  }
  .head-left {
    display: flex;
    flex-direction: column;
    gap: var(--enz-space-2);
  }
  .title-row {
    display: flex;
    align-items: center;
    flex-wrap: wrap;
    gap: var(--enz-space-3);
  }
  h1 {
    margin: 0;
    font-size: var(--enz-text-title1);
    font-weight: var(--enz-weight-bold);
    letter-spacing: -0.025em;
    line-height: 1.15;
  }
  .subtitle {
    margin: 0;
    color: var(--enz-text-muted);
    font-size: var(--enz-text-body);
  }
  .head-controls {
    display: flex;
    align-items: center;
    flex-wrap: wrap;
    gap: var(--enz-space-4);
  }

  .filter-bar {
    display: flex;
    align-items: center;
    justify-content: space-between;
    flex-wrap: wrap;
    gap: var(--enz-space-4);
    padding-bottom: var(--enz-space-4);
    border-bottom: var(--enz-stroke-hairline) solid var(--enz-border);
  }
  .sev-pills {
    display: flex;
    flex-wrap: wrap;
    gap: var(--enz-space-2);
  }
  .sev-pill {
    padding: 5px 12px;
    border-radius: var(--enz-radius-full);
    border: var(--enz-stroke-hairline) solid var(--enz-border);
    background: var(--enz-surface);
    color: var(--enz-text-muted);
    font-size: var(--enz-text-footnote);
    font-weight: var(--enz-weight-medium);
    cursor: pointer;
    transition: background var(--enz-motion-fast) ease, color var(--enz-motion-fast) ease, border-color var(--enz-motion-fast) ease;
  }
  .sev-pill:hover {
    background: var(--enz-surface-hover);
    color: var(--enz-text);
  }
  .sev-pill.active {
    background: var(--enz-accent-soft);
    border-color: color-mix(in srgb, var(--enz-accent) 40%, transparent);
    color: var(--enz-accent-ink-on-soft);
    font-weight: var(--enz-weight-semibold);
  }
  .total-meta {
    font-size: var(--enz-text-footnote);
    color: var(--enz-text-muted);
  }

  .categories:not(.single) { columns: 310px; column-gap: var(--enz-space-8); }
  .categories:not(.single) .cat-section { break-inside: avoid; margin-bottom: var(--enz-space-9); }
  .cat-section {
    display: flex;
    flex-direction: column;
    gap: var(--enz-space-5);
  }
  .cat-head {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: var(--enz-space-4);
  }
  .cat-title {
    display: flex;
    align-items: center;
    gap: var(--enz-space-3);
  }
  .cat-icon {
    width: 28px;
    height: 28px;
    border-radius: var(--enz-radius-md);
    background: var(--enz-surface);
    border: var(--enz-stroke-hairline) solid var(--enz-border);
    display: grid;
    place-items: center;
    color: var(--enz-text-muted);
  }
  .cat-icon.has-pinned {
    background: var(--enz-danger-soft);
    border-color: color-mix(in srgb, var(--enz-danger) 30%, transparent);
    color: var(--enz-tone-error-fg);
  }
  .cat-head h2 {
    margin: 0;
    font-size: var(--enz-text-title3);
    font-weight: var(--enz-weight-semibold);
    letter-spacing: -0.015em;
  }
  .cat-count {
    padding: 1px 8px;
    border-radius: var(--enz-radius-full);
    background: var(--enz-surface-alt);
    color: var(--enz-text-muted);
    font-size: var(--enz-text-label);
    font-weight: var(--enz-weight-semibold);
  }
  .card-grid {
    display: grid;
    grid-template-columns: repeat(auto-fill, minmax(min(310px, 100%), 1fr));
    gap: var(--enz-space-6);
  }

  .notif-card {
    display: flex;
    flex-direction: column;
    gap: var(--enz-space-4);
    padding: var(--enz-space-7);
    background: var(--enz-surface);
    border: var(--enz-stroke-hairline) solid var(--enz-border);
    border-radius: var(--enz-shape-card);
    box-shadow: var(--enz-elevation-1);
    min-width: 0;
  }
  .notif-card.pinned.critical {
    border-color: color-mix(in srgb, var(--enz-danger) 42%, var(--enz-border));
    background: color-mix(in srgb, var(--enz-danger-soft) 36%, var(--enz-surface));
  }
  .notif-card.pinned.warning {
    border-color: color-mix(in srgb, var(--enz-warning) 42%, var(--enz-border));
    background: color-mix(in srgb, var(--enz-warning-soft) 36%, var(--enz-surface));
  }
  .notif-card.dismissed {
    opacity: 0.72;
  }

  .card-top {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: var(--enz-space-3);
  }
  .card-badges {
    display: flex;
    align-items: center;
    flex-wrap: wrap;
    gap: var(--enz-space-2);
  }
  .pinned-tag {
    font-size: var(--enz-text-label);
    font-weight: var(--enz-weight-semibold);
    color: var(--enz-tone-error-fg);
    padding: 2px 7px;
    border-radius: var(--enz-radius-full);
    background: var(--enz-danger-soft);
  }
  .unread-dot {
    width: 8px;
    height: 8px;
    border-radius: 50%;
    background: var(--enz-accent);
  }
  .card-time {
    font-size: var(--enz-text-label);
    color: var(--enz-text-subtle);
    white-space: nowrap;
  }

  .card-title {
    margin: 0;
    font-size: var(--enz-text-section);
    font-weight: var(--enz-weight-semibold);
    line-height: 1.3;
    color: var(--enz-text);
  }
  .card-body {
    margin: 0;
    font-size: var(--enz-text-body);
    color: var(--enz-text-muted);
    line-height: 1.48;
    flex: 1;
  }

  .source-chip {
    display: inline-flex;
    align-items: center;
    gap: var(--enz-space-2);
    align-self: flex-start;
    padding: 3px 9px;
    border-radius: var(--enz-radius-md);
    background: var(--enz-background);
    border: var(--enz-stroke-hairline) solid var(--enz-border);
    font-family: var(--enz-font-mono);
    font-size: var(--enz-text-label);
    color: var(--enz-text-muted);
  }
  .source-kind {
    text-transform: uppercase;
    letter-spacing: 0.03em;
    color: var(--enz-text-subtle);
  }
  .source-name {
    color: var(--enz-text);
    font-weight: var(--enz-weight-medium);
  }

  .card-foot {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: var(--enz-space-3);
    padding-top: var(--enz-space-4);
    border-top: var(--enz-stroke-hairline) solid var(--enz-border);
    margin-top: auto;
  }
  .foot-left {
    display: flex;
    align-items: center;
    flex-wrap: wrap;
    gap: var(--enz-space-2);
  }
  .card-dismiss {
    display: inline-flex;
    align-items: center;
    gap: var(--enz-space-1);
    border: 0;
    background: transparent;
    color: var(--enz-text-muted);
    font-size: var(--enz-text-footnote);
    font-weight: var(--enz-weight-medium);
    padding: 4px 8px;
    border-radius: var(--enz-radius-full);
    cursor: pointer;
    transition: background var(--enz-motion-fast) ease, color var(--enz-motion-fast) ease;
  }
  .card-dismiss:hover {
    background: var(--enz-overlay-hover);
    color: var(--enz-text);
  }

  .state-card {
    display: flex;
    flex-direction: column;
    align-items: center;
    justify-content: center;
    gap: var(--enz-space-3);
    padding: var(--enz-space-12) var(--enz-space-8);
    background: var(--enz-surface);
    border: var(--enz-stroke-hairline) solid var(--enz-border);
    border-radius: var(--enz-shape-card);
    text-align: center;
  }
  .state-card.muted,
  .state-card p {
    margin: 0;
    color: var(--enz-text-muted);
  }
  .ok-icon {
    color: var(--enz-tone-success-fg);
  }

  @media (max-width: 720px) {
    .card-grid {
      grid-template-columns: 1fr;
    }
  }
</style>
