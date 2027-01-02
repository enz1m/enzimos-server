<script lang="ts">
  import type { Snippet } from "svelte";
  import { bytes } from "../format";
  import { currentLocale, t } from "../i18n";
  import { Button, Icon } from "../ui";
  import DriveIcon from "./DriveIcon.svelte";
  import type { PartKind, ProtectionType } from "./protection";

  let {
    types,
    loading,
    reopens = false,
    opening = false,
    filling = false,
    aside = () => false,
    again = () => false,
    disk,
    grows,
    ongrow,
    more,
  }: {
    types: ProtectionType[];
    /** The free space of the disks is still being read. */
    loading: boolean;
    /** The missing disks are connected again, but not used yet. */
    reopens?: boolean;
    opening?: boolean;
    /** Files are being copied to a new disk, so there is nothing to do for the missing one. */
    filling?: boolean;
    /** Whether this missing disk is connected although the pool went on without it. */
    aside?: (member: string) => boolean;
    /** Whether this missing disk can be used again with one button. */
    again?: (member: string) => boolean;
    disk: (member: string) => { name: string; look: { rotational: boolean; transport: string } };
    /** Whether this kind can get more space now. */
    grows: (type: ProtectionType) => boolean;
    ongrow: (type: ProtectionType) => void;
    more?: Snippet<[ProtectionType]>;
  } = $props();

  const list = (names: string[]) => new Intl.ListFormat(currentLocale()).format(names);
  const shared = $derived(types.filter((k) => k.space?.ready !== undefined));
  const lost = $derived(types.some((k) => k.missing.length));
  /** Drives drawn faded: the missing ones, or as many as may fail. */
  const faded = (k: ProtectionType) => k.missing.length || (k.spare ?? 0);

  function noRoom(k: ProtectionType) {
    if (lost) return types.some((other) => other.space) ? t("protection-room-back") : "";
    return k.readable ? t(loading ? "ui-smart-pool-checking" : "protection-room-unknown") : "";
  }

  function state(k: ProtectionType) {
    if (opening) return { text: t("backups-preparing"), bad: false };
    if (!k.readable) return { text: t("protection-closed"), bad: true };
    if (k.key === "fast" || k.key === "unsafe") return { text: t("protection-none"), bad: true };
    if (k.spare == null) return { text: t("ui-smart-pool-protection-hasn-t-been-checked"), bad: false };
    if (!k.spare) return { text: t("protection-none-now"), bad: true };
    return { text: t(k.missing.length ? "protection-survives-more" : "protection-survives", { count: k.spare }), bad: false };
  }
  function meaning(k: ProtectionType) {
    if (k.growing) return [t("smart-expand-closed")];
    if (k.missing.length && reopens) {
      const closed = k.closed.length ? [t("smart-closed-title", { folders: k.closed.join(", ") })] : [];
      return [t("smart-disk-back-title", { count: k.missing.length, disks: list(k.missing.map((m) => disk(m).name)) }), ...closed];
    }
    if (k.missing.length) {
      const count = k.missing.length;
      const folders = list(k.folders.map((f) => `“${f}”`));
      const away = k.missing.filter((m) => !aside(m));
      const lines = k.missing.filter(aside).map((m) => t("smart-set-aside", { disks: disk(m).name }));
      if (away.length) lines.push(t("protection-missing", { count: away.length, disks: list(away.map((m) => disk(m).name)) }));
      if (k.readable) {
        lines.push(t(k.saves ? "protection-opens-saves" : "protection-opens", { folders }));
        if (!filling) lines.push(k.missing.some(again) ? t("protection-use-again") : k.givenUp ? t("protection-add-disk") : t("protection-replace", { count }));
      } else if (k.complete === false) {
        lines.push(t("protection-parts", { count, folders: list(k.closed.map((f) => `“${f}”`)) }), t("protection-bring-back", { count }));
      } else {
        lines.push(t("smart-folders-closed", { count, folders: k.closed.join(", ") }), t("protection-reconnect", { count }));
      }
      return lines;
    }
    if (!k.readable) return [];
    if (k.key === "fast" || k.key === "unsafe") return [t(`protection-${k.key}-help`)];
    if (k.key === "mirror") return [t("protection-mirror-help")];
    if (k.outlook) return [t(k.outlook)];
    if (k.copies < 2) return [];
    return [t(k.spare == null ? "protection-copies-meant" : k.spare < k.copies - 1 ? "protection-copies-fewer" : "protection-copies", { count: k.copies })];
  }
  function part(k: ProtectionType, kind: PartKind, disks: string[] = []) {
    if (kind === "copies") return t("protection-part-copies", { count: k.copies - 1 });
    if (kind === "stuck") return disks.length === 1 ? t("protection-part-stuck", { disk: disk(disks[0]).name }) : t("protection-part-stuck-many", { count: disks.length });
    return t(`protection-part-${kind}`);
  }
</script>

<div class="types">
  <div class="grid" class:pairs={types.length === 2 || types.length === 4} class:one={types.length === 1}>
    {#each types as k, n (k.key)}
      {@const now = state(k)}
      {@const rest = types.length % 3}
      <section class:half={types.length > 4 && rest === 2 && n >= types.length - 2} class:full={types.length === 1 || (types.length > 4 && rest === 1 && n === types.length - 1)} class:last={types.length % 2 === 1 && n === types.length - 1} aria-label={t(`protection-type-${k.key}`)}>
        <h3>{t(`protection-type-${k.key}`)}</h3>
        <div class="room">
          {#if k.space}
            <span class="big"><strong>{bytes(k.space.room)}</strong> {t("protection-room")}</span>
            {#if k.space.ready !== undefined}
              <span>{k.space.ready == null ? t("protection-ready-unknown") : t("protection-ready", { size: bytes(k.space.ready) })}</span>
            {/if}
          {:else if noRoom(k)}
            <span>{noRoom(k)}</span>
          {/if}
        </div>
        <div class="fail">
          <span class="drives" aria-hidden="true">
            {#each [...k.missing, ...k.members.filter((m) => !k.missing.includes(m))] as member, at (member)}
              <span class="drive" class:faded={at < faded(k)}>
                <DriveIcon disk={disk(member).look} size={22} />{#if at < k.missing.length}<Icon name="x" size={16} />{/if}
              </span>
            {/each}
          </span>
          <b class:bad={now.bad}>{now.text}</b>
          {#each meaning(k) as line}<p>{line}</p>{/each}
        </div>
        <div class="split">
          {#if k.space}
            <div class="bar" aria-hidden="true">
              {#each k.space.parts as p (p.kind)}<i class={p.kind} style:flex-grow={p.bytes / 2 ** 20}></i>{/each}
            </div>
            <ul>
              {#each k.space.parts as p (p.kind)}
                <li>
                  <span class="key {p.kind}"></span>
                  <span class="what">{part(k, p.kind, p.disks)}{#if p.kind === "stuck"}<small>{t("protection-stuck-why")}</small>{/if}</span>
                  <b>{bytes(p.bytes)}</b>
                </li>
              {/each}
            </ul>
          {/if}
          {@render more?.(k)}
        </div>
        <div class="grow">
          {#if grows(k)}
            <Button size="md" target={t(`protection-type-${k.key}`)} onclick={() => ongrow(k)}>{t("protection-grow")}</Button>
            {#if k.adds != null}
              <small>{t(k.adds <= 0 ? "protection-grow-none" : k.space?.ready !== undefined && k.space.room - (k.space.ready ?? 0) > k.adds * 1.05 ? "protection-grow-limited" : "protection-grow-most", { size: bytes(k.adds) })}</small>
            {/if}
          {/if}
        </div>
      </section>
    {/each}
  </div>
  {#if shared.length > 1}<p class="note">{t("protection-shared", { types: list(shared.map((k) => t(`protection-type-${k.key}`))) })}</p>{/if}
</div>

<style>
  .types { --edge: 18px; container-type: inline-size; color: var(--enz-text); font-size: var(--enz-text-body); }
  h3, p, ul { margin: 0; padding: 0; list-style: none; }
  h3 { font-size: var(--enz-text-section); font-weight: var(--enz-weight-semibold); }
  b { font-weight: var(--enz-weight-semibold); }
  p, small, .room { color: var(--enz-text-muted); }
  small { font-size: var(--enz-text-footnote); line-height: 1.4; }
  .note { margin-block-start: var(--edge); }

  /* Cuts off the outer lines of the cells. */
  .grid { --side: 20px; display: grid; grid-template-columns: repeat(6, minmax(0, 1fr)); margin-inline: calc(-1 * var(--side)); margin-block: calc(-1 * var(--edge) + 4px) calc(-1 * var(--edge)); clip-path: inset(12px calc(var(--side) - 8px) 14px); overflow: hidden; }
  section { display: grid; grid-column: span 2; grid-row: span 5; grid-template-rows: subgrid; row-gap: 0; min-width: 0; margin: -1px 0 0 -1px; padding: var(--edge) var(--side); border: 1px solid var(--enz-border); border-inline-end: 0; border-block-end: 0; }
  /* A row that is empty in every column takes no space. */
  section > :has(> :global(*)) { margin-block-start: 14px; }
  .pairs section, section.half { grid-column: span 3; }
  section.full { grid-column: 1 / -1; grid-template: "name rest" auto "room rest" auto "fail rest" auto "grow rest" 1fr / minmax(0, 1fr) minmax(0, 1fr); column-gap: 40px; }
  .full h3 { grid-area: name; }
  .full .room { grid-area: room; }
  .full .fail { grid-area: fail; }
  .full > .split { grid-area: rest; align-self: center; margin-block-start: 0; }
  .full .grow { grid-area: grow; }

  .room, .fail, .grow { display: flex; flex-direction: column; align-items: flex-start; gap: 4px; }
  .big strong { margin-inline-end: 4px; color: var(--enz-text); font-size: var(--enz-text-title1); font-weight: var(--enz-weight-bold); letter-spacing: -0.02em; line-height: 1.1; font-variant-numeric: tabular-nums; }
  .fail p { line-height: 1.45; overflow-wrap: anywhere; }
  .bad { color: var(--enz-tone-error-fg); }
  .drives { display: flex; flex-wrap: wrap; gap: 3px; margin-block-end: 4px; }
  .drive { position: relative; display: grid; place-items: center; }
  .faded :global(img) { opacity: 0.3; }
  .faded :global(svg) { position: absolute; color: var(--enz-tone-error-fg); stroke-width: 3; }
  .grow { gap: 8px; }

  .split { display: flex; flex-direction: column; gap: 10px; min-width: 0; }
  .bar { display: flex; gap: 2px; height: 14px; overflow: hidden; border-radius: 5px; }
  .bar i { flex-basis: 0; min-width: 4px; }
  .files, .free { background: var(--enz-accent); }
  .copies { background: color-mix(in srgb, var(--enz-accent) 42%, var(--enz-surface)); }
  .rest { background: color-mix(in srgb, var(--enz-text) 38%, var(--enz-surface)); }
  .reserve { background: color-mix(in srgb, var(--enz-text) 16%, var(--enz-surface)); }
  .stuck { background: repeating-linear-gradient(135deg, color-mix(in srgb, var(--enz-text) 34%, var(--enz-surface)) 0 2px, var(--enz-surface) 2px 6px); }
  ul { display: flex; flex-direction: column; gap: 7px; }
  li { display: flex; align-items: baseline; gap: 8px; }
  li b { font-variant-numeric: tabular-nums; white-space: nowrap; }
  .key { flex: none; width: 10px; height: 10px; border-radius: 3px; }
  .what { display: flex; flex: 1; flex-direction: column; min-width: 0; overflow-wrap: anywhere; }

  @container (max-width: 699px) {
    .grid { --side: 14px; }
    .big strong { font-size: 24px; }
  }
  @container (max-width: 579px) {
    .grid { --side: 20px; }
    section, section.half { grid-column: span 3; }
    section.last { grid-column: 1 / -1; }
  }
  @container (max-width: 479px) {
    .grid { grid-template-columns: minmax(0, 1fr); }
    section, .pairs section, section.half, section.last, section.full { display: flex; flex-direction: column; grid-column: 1; grid-row: auto; }
    .full > .split { align-self: stretch; margin-block-start: 14px; }
  }
</style>
