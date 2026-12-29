<script lang="ts">
  import { ApiFailure, type files as liveFiles } from "../api/client";
  import { describe } from "../errors";
  import { t } from "../i18n";
  import { Icon } from "../ui";
  import { ICONS, kindOf, type Item } from "./items";

  // `small` sits beside the list and changes with every arrow key, so it waits a
  // moment and leaves out what is heavy to load.
  let { api, item, snapshot, small = false }: { api: Pick<typeof liveFiles, "url">; item: Item; snapshot?: string; small?: boolean } = $props();

  const LARGE_IMAGE = 25_000_000;
  const kind = $derived(kindOf(item));
  const url = $derived(api.url(item.share, item.path, { snapshot, inline: true }));
  const limit = $derived(small ? 4096 : 262_144);
  let settled = $state("");
  let broken = $state("");
  let read = $state.raw<{ url: string; text?: string; error?: string }>({ url: "" });
  const text = $derived(read.url === url ? read.text : undefined);
  const error = $derived(read.url === url ? read.error : undefined);

  $effect(() => {
    const next = url;
    const timer = setTimeout(() => (settled = next), small ? 150 : 0);
    return () => clearTimeout(timer);
  });
  $effect(() => {
    const from = settled;
    if (kind !== "text" || from !== url) return;
    read = { url: from };
    const controller = new AbortController();
    void (async () => {
      try {
        const headers = item.size ? { Range: `bytes=0-${limit - 1}` } : undefined;
        const response = await fetch(from, { headers, signal: controller.signal });
        if (!response.ok) {
          const { code = "http-error", message = "" } = await response.json().catch(() => ({}));
          throw new ApiFailure(response.status, code, message);
        }
        read = { url: from, text: await response.text() };
      } catch (err) {
        if (!controller.signal.aborted) read = { url: from, error: describe(err instanceof TypeError ? new ApiFailure(0, "unreachable", "") : err) };
      }
    })();
    return () => controller.abort();
  });
  const ready = $derived(settled === url && broken !== url);
</script>

{#if kind === "image" && ready && !(small && item.size > LARGE_IMAGE)}
  <img class:small src={url} alt={item.name} onerror={() => (broken = url)} />
{:else if kind === "video" && ready}
  <!-- svelte-ignore a11y_media_has_caption -->
  <video class:small src={url} controls preload="metadata"></video>
{:else if kind === "audio" && ready}
  <audio src={url} controls preload={small ? "none" : "metadata"}></audio>
{:else if kind === "text" && !error && (text || !small)}
  <pre class:small>{text ?? t("loading")}</pre>
  {#if !small && text !== undefined && item.size > limit}<p>{t("files-preview-cut")}</p>{/if}
{:else if small}
  <span class="blank" class:folder={kind === "folder"}><Icon name={ICONS[kind]} size={44} /></span>
{:else if error}
  <p class="error" role="alert">{error}</p>
{:else if kind === "file" || broken === url}
  <p>{t("files-preview-none")}</p>
{/if}

<style>
  img, video { display: block; width: 100%; max-height: 70vh; object-fit: contain; border-radius: var(--enz-shape-media); }
  video { background: #000; }
  img.small, video.small { height: auto; max-height: 260px; background: var(--enz-background); }
  audio { display: block; width: 100%; }
  pre { margin: 0; max-height: 60vh; overflow: auto; padding: var(--enz-space-5); border-radius: var(--enz-shape-row); background: var(--enz-surface-alt); color: var(--enz-text); font-family: var(--enz-font-mono); font-size: var(--enz-text-label); white-space: pre-wrap; overflow-wrap: anywhere; }
  @media (max-width: 820px) { img.small, video.small { max-height: 200px; object-fit: cover; } }
  pre.small { box-sizing: border-box; height: 130px; overflow: hidden; background: var(--enz-background); }
  .blank { display: grid; place-items: center; height: 130px; border-radius: var(--enz-shape-media); background: var(--enz-background); color: var(--enz-text-muted); }
  .blank.folder { color: var(--enz-accent); }
  p { margin: var(--enz-space-4) 0 0; color: var(--enz-text-muted); }
  .error { color: var(--enz-error); }
</style>
