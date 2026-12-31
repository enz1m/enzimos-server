import type { AssistantCard } from "./lib/api/generated/AssistantCard";
import type { AssistantLink } from "./lib/api/generated/AssistantLink";
import type { AssistantEntry } from "./lib/api/generated/AssistantEntry";
import type { AssistantShare } from "./lib/api/generated/AssistantShare";
import type { AssistantOverview } from "./lib/api/generated/AssistantOverview";
import type { Operation } from "./lib/api/generated/Operation";
import type { AssistantClient } from "./lib/assistant/chat";
import { destroyPlan } from "./demo-storage";

const now = Math.floor(Date.now() / 1000);
const card = (card: Partial<AssistantCard>): AssistantEntry => ({
  kind: "card",
  card: { state: "waiting", action: "app-restart", name: "", facts: [], access: [], level: null, needsPassword: false, review: false, operation: null, expires: now + 600, error: null, ...card },
});
const user = (text: string): AssistantEntry => ({ kind: "user", text });
const answer = (text: string, links: AssistantLink[] = []): AssistantEntry => ({ kind: "answer", text, links });
const look = (tool: string, about: string | null = null): AssistantEntry => ({ kind: "look", tool, about });

const person = (name: string, you = false, filesOnly = false) => ({ name, you, filesOnly });
const share = (folder: string, share: Partial<AssistantShare>): AssistantShare => ({
  folder, sharedAs: null, state: "open", everyoneOpens: false, everyoneChanges: false, open: [], change: [], waiting: [], ...share,
});

const slow: AssistantEntry[] = [
  user("Why is Jellyfin so slow tonight?"),
  look("get_apps", "Jellyfin"),
  look("get_app_logs", "Jellyfin"),
];
const why = answer("Jellyfin is short of memory. It may use **2 GB** and has been at that limit since 19:12, when a film began to be converted.\n\nThe server has 21 GB free, so a limit of 4 GB would do no harm.");
const limits = { action: "app-limits", name: "Jellyfin", facts: [{ key: "memory", value: "4 GB" }, { key: "cores", value: "0" }] };
const chats: Record<string, { title: string; items: AssistantEntry[]; running?: boolean; partial?: string }> = {
  assistant: { title: "Why is Jellyfin so slow tonight?", items: [...slow, why, card(limits)] },
  "assistant-running": { title: "Jellyfin is slow", items: slow, running: true, partial: "Jellyfin is short of memory. It may use **2 GB** and has been at that limit" },
  "assistant-done": {
    title: "Jellyfin and Immich",
    items: [
      ...slow, why, card({ ...limits, state: "done" }), answer("Done. Jellyfin may now use 4 GB."),
      user("ok and install immich"), look("find_app"),
      card({ action: "app-install", name: "Immich", state: "running", facts: [{ key: "version", value: "3.0.1" }, { key: "pool", value: "tank" }, { key: "new-shares", value: "photos" }], review: true }),
    ],
  },
  "assistant-links": {
    title: "Bring back a deleted file",
    items: [
      user("I deleted a file in family. How do I get it back?"), look("search_docs"),
      answer("You can bring it back in Files."),
      {
        kind: "guide", section: "People and shared folders#Restore a deleted file", title: "Restore a deleted file",
        text: "If you deleted the file in the dashboard:\n\n1. Open **Files** and open the shared folder.\n2. Choose **Recently deleted**.\n3. Find the file and choose **Restore**. It goes back to its original location.\n\nIf the name is taken, nothing is overwritten. Rename or move the current file first and try again.",
        links: [
          { page: "filesDeleted", target: "family", name: "family" },
          { page: "filesSnapshots", target: "family", name: "family" },
          { page: "backups", target: null, name: null },
        ],
      },
    ],
  },
  "assistant-shares": {
    title: "Which folders are shared?",
    items: [
      user("Which folders are shared, and with whom?"), look("get_storage"),
      {
        kind: "shares", incomplete: true,
        shares: [
          share("tank/documents", { open: [person("max", true)], change: [person("max", true)] }),
          share("tank/films", { everyoneOpens: true, change: [person("anna"), person("max", true)] }),
          share("tank/music", { open: [person("anna"), person("max", true), person("ben", false, true)], change: [person("max", true)], waiting: ["lisa"] }),
          share("vault/taxes", { state: "locked" }),
          share("attic/scans", { state: "unknown" }),
        ],
      },
    ],
  },
  "assistant-share": {
    title: "Share films with everyone",
    items: [
      user("Let everyone change files in films"), look("get_storage"),
      card({
        action: "share-change", name: "tank/films", review: true, operation: "demo", level: "write",
        facts: [{ key: "people", value: "anna, ben" }, { key: "access", value: "write" }, { key: "without", value: "lisa" }],
        access: [{ name: "anna", now: "none", then: "write" }, { name: "ben", now: "read", then: "write" }, { name: "max", now: "write", then: "write" }],
      }),
    ],
  },
  "assistant-shared": {
    title: "Let everyone see films",
    items: [
      user("Let everyone see films"), look("share_folder"), { kind: "problem", code: "shared-already", names: ["lisa"] },
      { kind: "shares", incomplete: false, shares: [share("tank/films", { open: [person("ben"), person("max", true)], change: [person("max", true)] })] },
    ],
  },
  "assistant-delete": {
    title: "Delete the pool tank",
    items: [
      user("delete the pool tank"), look("get_storage"),
      card({ action: "pool-delete", name: "tank", facts: [{ key: "size", value: "7.9 TB" }], needsPassword: true, review: true, operation: "demo" }),
    ],
  },
  "assistant-ends": {
    title: "Restart the Windows VM",
    items: [
      user("restart the windows vm"),
      card({ action: "vm-restart", name: "Windows 11", state: "declined" }),
      user("take a snapshot of photos"),
      card({ action: "folder-snapshot", name: "tank/photos", state: "expired" }),
      user("share the media folder with ben, he only needs to watch"),
      card({ action: "share-make", name: "tank/media", state: "refused", facts: [{ key: "people", value: "ben" }, { key: "access", value: "read" }] }),
      { kind: "problem", code: "stopped", names: [] },
    ],
  },
};
const models: AssistantOverview["models"] = [
  { id: "4b", title: "Qwen3.5 4B" },
  { id: "2b", title: "LFM3-VL 2B" },
];

export const assistantChatOf = (screen: string) => (chats[screen] ? screen : "");

/** Works like the server for the chats above; other questions get no answer. */
export function demoAssistant(screen: string): AssistantClient {
  const none = screen === "assistant-none";
  const at = (id: string) => (chats[id] ??= { title: "", items: [] });
  const change = (n: number, state: AssistantCard["state"]) => {
    const chat = Object.values(chats)[Math.floor(n / 100)];
    chat.items = chat.items.map((entry, i) => (i === n % 100 && entry.kind === "card" ? { kind: "card", card: { ...entry.card, state } } : entry));
  };
  return {
    overview: async () => ({
      problem: none ? "noModel" : null,
      models: none ? [] : models,
      defaultModel: none ? null : "2b",
      chats: Object.entries(chats).map(([id, { title }], i) => ({ id, title, updated: now - 60 - i * 9000 })),
    }),
    chat: async (id) => {
      const base = Object.keys(chats).indexOf(id) * 100;
      const { title, items, running = false, partial = "" } = at(id);
      return { id, title, running, checking: false, partial, items: items.map((entry, i) => ({ id: base + i, at: now, entry })) };
    },
    send: async ({ chat = "new", text }) => {
      const open = at(chat);
      open.title ||= text;
      open.items = [...open.items, user(text), { kind: "problem", code: "assistant-no-answer", names: [] }];
      return { chat };
    },
    stop: async (id) => { at(id).running = false; },
    forget: async (id) => { delete chats[id]; },
    allow: async (n) => change(n, "done"),
    choose: async (n, level) => {
      const chat = Object.values(chats)[Math.floor(n / 100)];
      chat.items = chat.items.map((entry, i) =>
        i === n % 100 && entry.kind === "card"
          ? { kind: "card", card: { ...entry.card, level, access: entry.card.access.map((one) => ({ ...one, then: one.now === "write" || level === "write" ? "write" : "read" })) } }
          : entry,
      );
    },
    decline: async (n) => change(n, "declined"),
    plan: async () => ({ plan: destroyPlan }) as unknown as Operation,
  };
}
