import { request } from "../api/client";
import type { AccessLevel } from "../api/generated/AccessLevel";
import type { AssistantCard } from "../api/generated/AssistantCard";
import type { AssistantChat } from "../api/generated/AssistantChat";
import type { AssistantFact } from "../api/generated/AssistantFact";
import type { AssistantMessage } from "../api/generated/AssistantMessage";
import type { AssistantOverview } from "../api/generated/AssistantOverview";
import type { Operation } from "../api/generated/Operation";
import type { ShareLevel } from "../api/generated/ShareLevel";
import { t } from "../i18n";

const at = (id: string) => `/assistant/chats/${encodeURIComponent(id)}`;

export const assistantApi = {
  overview: () => request<AssistantOverview>("GET", "/assistant"),
  /** Without the entries up to `after`, except for cards and the last answer. */
  chat: (id: string, after: number, signal: AbortSignal) =>
    request<AssistantChat>("GET", `${at(id)}?after=${after}&guides=2`, undefined, signal),
  send: (message: AssistantMessage) => request<{ chat: string }>("POST", "/assistant/messages", message),
  stop: (id: string) => request<void>("POST", `${at(id)}/stop`, {}),
  forget: (id: string) => request<void>("DELETE", at(id)),
  allow: (card: number, password?: string, operation?: string) => request<void>("POST", `/assistant/cards/${card}/allow`, { password, operation }, AbortSignal.timeout(30_000)),
  choose: (card: number, level: ShareLevel) => request<void>("POST", `/assistant/cards/${card}/access`, { level }, AbortSignal.timeout(30_000)),
  decline: (card: number, operation?: string) => request<void>("POST", `/assistant/cards/${card}/decline`, { operation }, AbortSignal.timeout(30_000)),
  plan: (operation: string) => request<Operation>("GET", `/operations/${operation}`),
};
export type AssistantClient = typeof assistantApi;

/** What was known of the chat with what came since. */
export function joined(known: AssistantChat | null, next: AssistantChat): AssistantChat {
  const items = new Map([...(known?.items ?? []), ...next.items].map((item) => [item.id, item]));
  return { ...next, items: [...items.values()] };
}

/** Whether the chat changes without anyone doing something. */
export const moving = (chat: AssistantChat | null) =>
  !!chat && (chat.running || chat.checking || chat.items.some(({ entry }) => entry.kind === "card" && entry.card.state === "running"));

const ICONS: [RegExp, string][] = [
  [/^backup-|-backup$/, "archive"],
  [/-snapshot$/, "camera"],
  [/^disk-|-(delete|remove)$/, "trash-2"],
  [/-(stop|shutdown|force-off)$/, "square"],
  [/-(start|resume)$/, "play"],
  [/-pause$/, "pause"],
  [/-restart$/, "refresh-cw"],
  [/-(install|update)$/, "download"],
  [/^folder-/, "folder-plus"],
  [/^share-/, "share-2"],
];
export const cardIcon = (action: string) => ICONS.find(([pattern]) => pattern.test(action))?.[1] ?? "sliders-horizontal";

export const forGood = (card: AssistantCard) => /^disk-erase$|-delete$/.test(card.action);

/** What a card is about. The words are the dashboard's own, the names come from the server's plan. */
export const cardTitle = (card: AssistantCard) => t(`assistant-card-${card.action}`, { name: card.name });

/** The facts of a card that its list of people doesn't show better. */
export const plainFacts = ({ facts, access }: AssistantCard) => facts.filter(({ key }) => !access.length || !["people", "access"].includes(key));

export const accessText = (level: AccessLevel) => t(level === "none" ? "access-none" : `assistant-access-${level}`);

export function factText({ key, value }: AssistantFact): string {
  if (key === "protection") return value === "fastMirror" ? t("ui-smart-pool-fast-mirror") : t(`folder-level-${value}`);
  if (key === "access") return accessText(value === "write" ? "write" : "read");
  if ((key === "memory" || key === "cores") && value === "0") return t("assistant-no-limit");
  return value;
}

export function lookText(tool: string, about: string | null): string {
  if (tool === "get_app_logs") return t("assistant-look-logs", { name: about ?? "" });
  if (tool === "search_docs") return t("assistant-look-docs");
  if (tool === "find_app") return t("assistant-look-catalogue");
  if (about) return t("assistant-look-one", { name: about });
  const what = tool.replace(/^get_/, "");
  return t(["apps", "vms", "storage", "activity", "backups"].includes(what) ? `assistant-look-${what}` : "assistant-look-server");
}

export function problemText(code: string): string {
  if (["no-share-passwords", "access-unsettled"].includes(code)) return t(`assistant-problem-${code}`);
  if (code === "stopped") return t("assistant-problem-stopped");
  if (code === "install-pending") return t("assistant-install-pending");
  if (code === "card-results") return t("assistant-card-results");
  if (code === "unchanged") return t("assistant-problem-unchanged");
  if (code === "no-guests") return t("assistant-problem-no-guests");
  if (code === "shared-already") return t("assistant-problem-shared-already");
  if (code === "no-guide") return t("assistant-problem-no-guide");
  if (code === "cut") return t("assistant-problem-cut");
  if (code === "busy") return t("assistant-problem-busy");
  if (code === "assistant-no-answer") return t("assistant-problem-no-answer");
  if (code === "ai-memory-cap") return t("error-ai-memory-cap");
  if (code === "ai-out-of-memory") return t("assistant-problem-memory");
  if (code.startsWith("ai-")) return t("error-ai-unavailable");
  return t("assistant-problem-other");
}

export type Piece = { text: string; bold?: boolean; code?: boolean };
export type Block = { list: boolean; /** The first number of a numbered list. */ start?: number; lines: Piece[][] };

/** The little formatting models use. Links and pictures stay the text they are. */
export function blocks(text: string): Block[] {
  const all: Block[] = [];
  let apart = true;
  for (const raw of text.split("\n")) {
    const line = raw.trim();
    if (!line) {
      apart = true;
      continue;
    }
    const item = line.match(/^(?:[-*•]|(\d+)[.)])\s+(.*)$/);
    const list = !!item;
    const words = (item ? item[2] : line.replace(/^#+\s+/, ""))
      .split(/(\*\*[^*]+\*\*|`[^`]+`)/)
      .filter(Boolean)
      .map((part): Piece => {
        if (/^\*\*.+\*\*$/.test(part)) return { text: part.slice(2, -2), bold: true };
        if (/^`.+`$/.test(part)) return { text: part.slice(1, -1), code: true };
        return { text: part };
      });
    const last = all.at(-1);
    const start = item?.[1] ? Number(item[1]) : undefined;
    if (last && last.list === list && !last.start === !start && (list || !apart)) last.lines.push(words);
    else all.push({ list, start, lines: [words] });
    apart = false;
  }
  return all;
}
