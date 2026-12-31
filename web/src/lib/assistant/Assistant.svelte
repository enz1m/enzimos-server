<script lang="ts">
  // The Assistant beside every page. The answer is written on the server and goes on when this
  // is closed; here it is only shown.
  import { onMount, tick } from "svelte";
  import type { AssistantCard } from "../api/generated/AssistantCard";
  import type { ShareLevel } from "../api/generated/ShareLevel";
  import type { AssistantChat } from "../api/generated/AssistantChat";
  import type { AssistantOverview } from "../api/generated/AssistantOverview";
  import { ApiFailure } from "../api/client";
  import { sentence } from "../errors";
  import { relativeTime } from "../format";
  import { t } from "../i18n";
  import { pollVisible } from "../poll";
  import { holdPage } from "../updated";
  import { Button, Icon, IconButton, Question } from "../ui";
  import { notifyChanges } from "./changes";
  import Card from "./Card.svelte";
  import Review from "./Review.svelte";
  import Shares from "./Shares.svelte";
  import { assistantApi, blocks, joined, lookText, moving, problemText, type AssistantClient } from "./chat";
  import Guide from "./Guide.svelte";
  import Links from "./Links.svelte";
  import Words from "./Words.svelte";

  let { client = assistantApi, chatId = $bindable(""), text = $bindable(""), menuOpen = "", onclose, onnavigate, onlink = onnavigate }: {
    client?: AssistantClient;
    /** The chat that is open; empty for a new one. */
    chatId?: string;
    /** What was typed and not sent yet. */
    text?: string;
    menuOpen?: "" | "chats" | "mode" | "model";
    onclose: () => void;
    onnavigate: (page: string) => void;
    /** Opens a page beside the chat. */
    onlink?: (page: string) => void;
  } = $props();

  const remembered = (key: string) => {
    try { return localStorage.getItem(key) ?? ""; } catch { return ""; }
  };
  const remember = (key: string, value: string) => {
    try { localStorage.setItem(key, value); } catch {}
  };

  let overview = $state.raw<AssistantOverview | null>(null);
  let chat = $state.raw<AssistantChat | null>(null);
  /** A question the server has and that this page has not read back yet. */
  let sent = $state("");
  let error = $state("");
  let sending = $state(false);
  let acting = $state(0);
  let choosing = $state(0);
  let refreshing = $state(0);
  let refreshError = $state("");
  let lookOnly = $state(remembered("enzimos-assistant-look") === "1");
  let model = $state(remembered("enzimos-assistant-model"));
  // svelte-ignore state_referenced_locally
  let menu = $state(menuOpen);
  let forgetting = $state(false);
  let reviewing = $state<{ id: number; card: AssistantCard } | null>(null);
  let reviewOpen = $state(false);
  let now = $state(Date.now() / 1000);
  let log = $state<HTMLElement>();
  let field = $state<HTMLTextAreaElement>();
  let asking: AbortController | null = null;

  const models = $derived(overview?.models ?? []);
  const chosen = $derived(models.find((m) => m.id === model) ?? models.find((m) => m.id === overview?.defaultModel) ?? models[0]);
  const problem = $derived(overview?.problem ?? null);
  const running = $derived(sending || !!sent || !!chat?.running);
  const title = $derived(chat?.title || t("assistant-new"));

  async function loadOverview() {
    try {
      overview = await client.overview();
    } catch (e) {
      error = sentence(e);
    }
  }

  // One at a time: what someone did ends the question before it, and the timer waits for it.
  async function follow() {
    asking?.abort();
    asking = null;
    const id = chatId;
    if (!id) return;
    const mine = (asking = new AbortController());
    const late = setTimeout(() => mine.abort(), 30_000);
    try {
      const next = await client.chat(id, chat?.items.at(-1)?.id ?? 0, mine.signal);
      if (asking !== mine) return;
      const atEnd = !log || log.scrollHeight - log.scrollTop - log.clientHeight < 60;
      notifyChanges(chat, next);
      chat = joined(chat, next);
      sent = "";
      refreshing = 0;
      refreshError = "";
      if (atEnd) void toEnd();
    } catch (e) {
      if (asking !== mine) return;
      if (e instanceof ApiFailure && e.status === 404) {
        text ||= sent;
        open("");
        error = sentence(e);
      } else if (refreshing || sent || !chat) refreshError = sentence(e);
    } finally {
      clearTimeout(late);
      if (asking === mine) asking = null;
    }
  }

  // On a touch screen this would bring up the keyboard.
  const toField = () => { if (matchMedia("(pointer: fine)").matches) field?.focus(); };

  async function toEnd() {
    await tick();
    if (log) log.scrollTop = log.scrollHeight;
  }

  onMount(() => {
    void loadOverview();
    void follow().then(toEnd);
    toField();
    return pollVisible(() => {
      now = Date.now() / 1000;
      if (overview?.problem) return loadOverview();
    }, 5000);
  });
  const lively = $derived(!!refreshing || !!sent || (!!chatId && !chat) || moving(chat));
  $effect(() => {
    if (lively) return pollVisible(() => { if (!asking) void follow(); }, 600);
  });

  $effect(() => {
    if (running || lively) return holdPage();
  });

  async function send(said = text.trim()) {
    if (!said || running || !chosen) return;
    sending = true;
    error = "";
    try {
      const reply = await client.send({ ...(chatId ? { chat: chatId } : {}), text: said, model: chosen.id, lookOnly });
      text = "";
      sent = said;
      chatId = reply.chat;
      await follow();
      await toEnd();
      void loadOverview();
    } catch (e) {
      error = sentence(e);
    } finally {
      sending = false;
    }
  }

  async function stop() {
    if (!chatId) return;
    await client.stop(chatId).catch((e) => (error = sentence(e)));
    await follow();
  }

  function open(id: string) {
    menu = "";
    if (id === chatId && chat) return;
    chatId = id;
    chat = null;
    sent = "";
    refreshing = 0;
    refreshError = "";
    error = "";
    void follow().then(toEnd);
    toField();
  }

  async function forget() {
    forgetting = false;
    try {
      await client.forget(chatId);
      open("");
      void loadOverview();
    } catch (e) {
      error = sentence(e);
    }
  }

  async function act(id: number, run: () => Promise<void>) {
    const current = chatId;
    acting = id;
    error = "";
    try {
      await run();
    } catch (e) {
      if (current === chatId) error = sentence(e);
    } finally {
      acting = 0;
      if (current === chatId) await refreshCard(id);
    }
  }

  async function choose(id: number, level: ShareLevel) {
    const current = chatId;
    choosing = id;
    error = "";
    try {
      await client.choose(id, level);
    } catch (e) {
      if (current === chatId) error = sentence(e);
    }
    if (current === chatId) await follow();
    choosing = 0;
  }

  // A lost response can follow a successful submission. Retry only the read.
  async function refreshCard(id: number) {
    refreshing = id;
    await follow();
  }

  /** Whether the guide answers the question that the entry `id` belongs to. */
  function guided(id: number): boolean {
    const later = (chat?.items ?? []).filter((item) => item.id > id);
    const next = later.findIndex(({ entry }) => entry.kind === "user");
    return later.slice(0, next < 0 ? undefined : next).some(({ entry }) => entry.kind === "guide");
  }

  function onkeydown(e: KeyboardEvent) {
    if (e.key === "Escape" && menu) {
      menu = "";
      e.stopPropagation();
    }
  }
  function onenter(e: KeyboardEvent) {
    if (e.key !== "Enter" || e.shiftKey || e.isComposing) return;
    e.preventDefault();
    void send();
  }
</script>

<svelte:document onclick={(e) => { if (menu && !(e.target as Element).closest?.("[data-assistant-menu]")) menu = ""; }} />

<!-- svelte-ignore a11y_no_noninteractive_element_interactions -->
<aside aria-label={t("assistant")} {onkeydown}>
  <header>
    <span class="holder" data-assistant-menu>
      <button type="button" class="title" aria-haspopup="menu" aria-expanded={menu === "chats"} onclick={() => (menu = menu === "chats" ? "" : "chats")}>
        <span>{title}</span><Icon name="chevron-down" size={14} />
      </button>
      {#if menu === "chats"}
        <div class="menu chats" role="menu" aria-label={t("assistant-chats")}>
          {#each overview?.chats ?? [] as entry (entry.id)}
            <button type="button" role="menuitem" class:on={entry.id === chatId} onclick={() => open(entry.id)}>
              <span class="cut">{entry.title}</span><small>{relativeTime(entry.updated)}</small>
            </button>
          {:else}<p class="quiet">{t("assistant-no-chats")}</p>{/each}
        </div>
      {/if}
    </span>
    {#if chat}<IconButton icon="trash-2" label={t("assistant-forget")} onclick={() => (forgetting = true)} />{/if}
    <IconButton icon="square-pen" label={t("assistant-new")} onclick={() => open("")} />
    <IconButton icon="x" label={t("close")} onclick={onclose} />
  </header>

  {#if problem && !chat}
    {@const key = { noModel: "none", off: "off", memoryCap: "cap", unavailable: "away" }[problem]}
    <div class="empty">
      <Icon name="sparkles" size={28} />
      <h2>{t(`assistant-${key}-title`)}</h2>
      <p>{key === "cap" ? t("error-ai-memory-cap") : t(`assistant-${key}-text`)}</p>
      <Button variant="primary" onclick={() => onnavigate("local-ai")}>{t("assistant-open-ai")}</Button>
    </div>
  {:else if !chat && !chatId}
    <div class="empty">
      {#if overview}<Icon name="sparkles" size={28} /><h2>{t("assistant-hello")}</h2>{/if}
    </div>
  {:else}
    <div class="log" role="log" aria-label={title} bind:this={log}>
      {#each chat?.items ?? [] as { id, entry } (id)}
        {#if entry.kind === "user"}<div class="me">{entry.text}</div>
        {:else if entry.kind === "answer"}
          <div class="answer"><Words blocks={blocks(entry.text)} /></div>
          <Links links={entry.links} {onlink} />
        {:else if entry.kind === "guide"}<Guide title={entry.title} text={entry.text} links={entry.links} {onlink} />
        {:else if entry.kind === "shares"}<Shares shares={entry.shares} incomplete={entry.incomplete} />
        {:else if entry.kind === "look" && entry.tool === "search_docs" && guided(id)}<!-- The card says the same. -->
        {:else if entry.kind === "look"}<div class="step"><Icon name="eye" size={14} />{lookText(entry.tool, entry.about)}</div>
        {:else if entry.kind === "problem"}<div class="step"><Icon name={entry.code === "stopped" || entry.code === "unchanged" ? "circle-stop" : ["no-guide", "no-guests", "shared-already", "no-share-passwords", "access-unsettled"].includes(entry.code) ? "info" : "triangle-alert"} size={14} /><span>{problemText(entry.code)}{#if entry.names?.length}<br />{t("assistant-problem-no-password", { names: entry.names.join(", ") })}{/if}</span></div>
          {#if entry.code === "cut" && id === chat?.items.at(-1)?.id && !running}<div><Button onclick={() => send(t("assistant-continue"))}>{t("assistant-continue")}</Button></div>{/if}
        {:else if entry.kind === "card"}
          <Card
            card={entry.card}
            {now}
            busy={acting === id || refreshing === id}
            choosing={choosing === id}
            onchoose={(level) => choose(id, level)}
            onallow={() => act(id, () => client.allow(id))}
            onreview={() => { reviewing = { id, card: entry.card }; reviewOpen = true; }}
            ondecline={() => act(id, () => client.decline(id, entry.card.operation ?? undefined))}
          />
        {:else}<div class="step"><Icon name="info" size={14} />{t("assistant-page-old")}</div>
        {/if}
      {/each}
      {#if sent}<div class="me">{sent}</div>{/if}
      {#if chat?.partial}<div class="answer"><Words blocks={blocks(chat.partial)} /></div>{/if}
    </div>
    {#if running}<p class="working" role="status"><span class="spinner" aria-hidden="true"></span>{t("assistant-working")}</p>{/if}
  {/if}

  {#if error || refreshError}<p class="error" role="alert">{error || refreshError}</p>{/if}

  {#if !problem || chat}
    <div class="box">
      <textarea
        bind:this={field}
        bind:value={text}
        rows="1"
        maxlength="4000"
        aria-label={t("assistant-ask")}
        placeholder={t("assistant-ask")}
        onkeydown={onenter}
      ></textarea>
      <div class="tools">
        <span class="holder" data-assistant-menu>
          <button type="button" class="pick" aria-haspopup="menu" aria-expanded={menu === "mode"} onclick={() => (menu = menu === "mode" ? "" : "mode")}>
            <Icon name={lookOnly ? "eye" : "shield-check"} /><span class="cut">{t(lookOnly ? "assistant-look-only" : "assistant-ask-first")}</span><Icon name="chevron-down" size={12} />
          </button>
          {#if menu === "mode"}
            <div class="menu up" role="menu" aria-label={t("assistant-mode")}>
              {#each [false, true] as only (only)}
                <button type="button" role="menuitemradio" aria-checked={lookOnly === only} class="two" class:on={lookOnly === only}
                  onclick={() => { lookOnly = only; remember("enzimos-assistant-look", only ? "1" : ""); menu = ""; }}>
                  <Icon name={only ? "eye" : "shield-check"} />
                  <span><b>{t(only ? "assistant-look-only" : "assistant-ask-first")}</b><small>{t(only ? "assistant-look-only-text" : "assistant-ask-first-text")}</small></span>
                  {#if lookOnly === only}<Icon name="check" />{/if}
                </button>
              {/each}
            </div>
          {/if}
        </span>
        <span class="holder end" data-assistant-menu>
          {#if chosen}
            <button type="button" class="pick" disabled={models.length < 2} aria-haspopup="menu" aria-expanded={menu === "model"} onclick={() => (menu = menu === "model" ? "" : "model")}>
              <Icon name="cpu" /><span class="cut">{chosen.title}</span>{#if models.length > 1}<Icon name="chevron-down" size={12} />{/if}
            </button>
          {/if}
          {#if menu === "model"}
            <div class="menu up right" role="menu" aria-label={t("assistant-model")}>
              {#each models as one (one.id)}
                <button type="button" role="menuitemradio" aria-checked={one.id === chosen?.id} class:on={one.id === chosen?.id}
                  onclick={() => { model = one.id; remember("enzimos-assistant-model", one.id); menu = ""; }}>
                  <span class="cut">{one.title}</span>{#if one.id === chosen?.id}<Icon name="check" />{/if}
                </button>
              {/each}
            </div>
          {/if}
        </span>
        {#if running}
          <button type="button" class="send" aria-label={t("assistant-stop")} title={t("assistant-stop")} disabled={!chat?.running} onclick={stop}><span class="halt"></span></button>
        {:else}
          <button type="button" class="send" aria-label={t("assistant-send")} title={t("assistant-send")} disabled={!text.trim() || !chosen} onclick={() => send()}><Icon name="arrow-up" /></button>
        {/if}
      </div>
    </div>
    <p class="never">{t("assistant-never")}</p>
  {/if}
</aside>

<Question bind:open={forgetting} icon="trash-2" title={t("assistant-forget-title")} text={t("assistant-forget-text")} confirm={t("assistant-forget")} destructive onconfirm={forget} />
{#if reviewing}{#key `${reviewing.id} ${reviewing.card.operation}`}
  <Review bind:open={reviewOpen} id={reviewing.id} card={reviewing.card} {client} onallowed={() => refreshCard(reviewing!.id)} />
{/key}{/if}

<style>
  aside { position: relative; display: flex; flex: 1; flex-direction: column; min-width: 0; min-height: 0; background: var(--enz-surface); color: var(--enz-text); }
  header { display: flex; flex: none; align-items: center; padding: var(--enz-space-4) var(--enz-space-4) var(--enz-space-2) var(--enz-space-5); }
  .holder { position: relative; display: inline-flex; min-width: 0; }
  header .holder { flex: 1; }
  button { font: inherit; color: inherit; cursor: pointer; }
  .title { display: inline-flex; align-items: center; gap: var(--enz-space-3); min-width: 0; height: var(--enz-control-height); padding: 0 var(--enz-space-4); border: 0; border-radius: var(--enz-radius-full); background: none; font-size: var(--enz-text-section); font-weight: var(--enz-weight-semibold); }
  .title span, .cut { min-width: 0; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  .title:hover, .pick:hover:not(:disabled) { background: var(--enz-overlay-hover); }
  button:focus-visible { outline: var(--enz-stroke-focus-ring) solid var(--enz-focus-ring); outline-offset: 1px; }

  .log { display: flex; flex: 1; flex-direction: column; gap: var(--enz-space-7); min-height: 0; overflow-y: auto; padding: var(--enz-space-6) var(--enz-space-9) var(--enz-space-8); }
  .me { align-self: flex-end; max-width: 85%; padding: var(--enz-space-4) var(--enz-space-6); border-radius: 14px; background: var(--enz-accent-filled); color: var(--enz-accent-filled-ink); white-space: pre-wrap; overflow-wrap: anywhere; }
  .answer { display: flex; flex-direction: column; gap: var(--enz-space-4); line-height: 1.5; overflow-wrap: anywhere; }
  .step { display: flex; align-items: center; gap: var(--enz-space-4); color: var(--enz-text-muted); overflow-wrap: anywhere; }
  .step + .step { margin-top: calc(-1 * var(--enz-space-4)); }
  .working { display: flex; flex: none; align-items: center; gap: var(--enz-space-4); margin: 0; padding: 0 var(--enz-space-9) var(--enz-space-4); color: var(--enz-text-muted); }
  .spinner { width: 12px; height: 12px; border: 2px solid var(--enz-border-strong); border-top-color: var(--enz-accent); border-radius: 50%; animation: spin 0.8s linear infinite; }
  @keyframes spin { to { transform: rotate(360deg); } }
  @media (prefers-reduced-motion: reduce) { .spinner { animation-duration: 2.4s; } }

  .empty { display: flex; flex: 1; flex-direction: column; align-items: center; justify-content: center; gap: var(--enz-space-5); padding: var(--enz-space-10); color: var(--enz-text-muted); text-align: center; }
  .empty h2 { margin: 0; color: var(--enz-text); font-size: var(--enz-text-title3); font-weight: var(--enz-weight-semibold); }
  .empty p { max-width: 320px; margin: 0 0 var(--enz-space-4); }
  .error { flex: none; margin: 0; padding: 0 var(--enz-space-9) var(--enz-space-4); color: var(--enz-error); overflow-wrap: anywhere; }

  .box { flex: none; margin: 0 var(--enz-space-6); padding: var(--enz-space-3); border: var(--enz-stroke-hairline) solid var(--enz-field-border); border-radius: 16px; background: var(--enz-field); }
  .box:focus-within { border-color: var(--enz-accent); }
  textarea { display: block; width: 100%; max-height: 160px; padding: var(--enz-space-4) var(--enz-space-4) var(--enz-space-5); border: 0; outline: 0; background: none; color: inherit; font: inherit; line-height: 1.45; resize: none; field-sizing: content; box-sizing: border-box; }
  textarea::placeholder { color: var(--enz-text-subtle); }
  .tools { display: flex; align-items: center; gap: var(--enz-space-2); min-width: 0; }
  .end { margin-inline-start: auto; }
  @media (max-width: 480px) { .end .pick > :global(:first-child) { display: none; } }
  .pick { display: inline-flex; align-items: center; gap: var(--enz-space-3); min-width: 0; height: 30px; padding: 0 var(--enz-space-4); border: 0; border-radius: var(--enz-radius-full); background: none; color: var(--enz-text-muted); }
  .pick:disabled { cursor: default; }
  .send { display: inline-grid; flex: none; place-items: center; width: 32px; height: 32px; padding: 0; border: 0; border-radius: 50%; background: var(--enz-accent-filled); color: var(--enz-accent-filled-ink); }
  .send:disabled { background: var(--enz-overlay-pressed); color: var(--enz-text-subtle); cursor: default; }
  .halt { width: 11px; height: 11px; border-radius: 2px; background: currentColor; }
  .never { flex: none; margin: 0; padding: var(--enz-space-3) var(--enz-space-9) var(--enz-space-5); color: var(--enz-text-subtle); font-size: var(--enz-text-footnote); text-align: center; }

  .menu { position: absolute; z-index: 5; top: calc(100% + 4px); inset-inline-start: 0; display: flex; flex-direction: column; width: 300px; max-width: calc(100vw - 48px); max-height: 60vh; overflow-y: auto; padding: var(--enz-space-3); border: var(--enz-stroke-hairline) solid var(--enz-border); border-radius: var(--enz-shape-popover); background: var(--enz-surface-elevated); box-shadow: var(--enz-elevation-4); }
  .menu.up { top: auto; bottom: calc(100% + 6px); }
  .menu.right { inset-inline: auto 0; width: 240px; }
  .menu button { display: flex; flex: none; align-items: center; gap: var(--enz-space-5); padding: var(--enz-space-4) var(--enz-space-5); border: 0; border-radius: var(--enz-shape-row); background: none; text-align: start; }
  .menu button:hover { background: var(--enz-overlay-hover); }
  .menu button > span { flex: 1; min-width: 0; }
  .menu .two { align-items: flex-start; }
  .menu b { display: block; font-weight: var(--enz-weight-semibold); }
  .menu small { flex: none; color: var(--enz-text-muted); font-size: var(--enz-text-footnote); }
  .menu .on { background: var(--enz-sidebar-selected-bg); }
  .quiet { margin: 0; padding: var(--enz-space-4) var(--enz-space-5); color: var(--enz-text-muted); }
</style>
