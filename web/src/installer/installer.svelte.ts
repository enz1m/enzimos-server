import { preferred, say, type Text } from "./texts";
import { browserTimeZone } from "../lib/timezones";

export type Disk = {
  id: string;
  name: string;
  model: string;
  serial: string;
  size: string;
  kind: Text;
  holds: Text;
  refused?: Text;
  erase?: Text;
  pools: string[];
  locked: boolean;
  seen: string;
};

export type Network = { mode: "automatic" } | { mode: "fixed"; address: string; gateway: string; dns: string[] };

export type Page = "" | "start" | "disk" | "server" | "protection" | "review";

export type Draft = { encrypted: boolean; language: string; keyboard: string; disk: string; hostname: string; network: Network; timeZone: string; page: Page };

export type Phase =
  | { name: "choosing" }
  | { name: "countdown"; seconds: number; from: string }
  | { name: "installing"; step: string; percent: number }
  | { name: "failed"; step: string; changed: boolean; text: Text | null; detail: string; encrypted: boolean; keyWritten: boolean; recoveryKey: string | null }
  | { name: "done"; encrypted: boolean; tpm: boolean; secure: boolean | null; fingerprint: string | null; startMenu: string | null; keyWritten: boolean; recoveryKey: string | null }
  | { name: "over"; action: "restart" | "off" };

export type Sign = {
  addresses: string[];
  public: boolean;
  fingerprint: string;
  code: string;
  wait: number | null;
  guest: string | null;
  qr: { side: number; path: string } | null;
};

export type State = {
  here: boolean;
  way: "screen" | "web" | "text";
  phase: Phase;
  notice: Text | null;
  draft: Draft;
  disks: Disk[];
  tpm: boolean;
  networkLength: number;
  steps: string[];
  addresses: string[];
  languages: { tag: string; name: string }[];
  keyboards: { unavailable: string; id: string; name: string }[];
  sign: Sign | null;
};

type Reply = { status: number; body: Record<string, unknown> | null };

async function ask(path: string, body?: unknown): Promise<Reply> {
  const response = await fetch(`/api/${path}`, {
    ...(body === undefined ? {} : { method: "POST", headers: { "content-type": "application/json" }, body: JSON.stringify(body) }),
    signal: AbortSignal.timeout(8000),
  });
  const json = response.headers.get("content-type") === "application/json";
  return { status: response.status, body: json ? await response.json() : null };
}

class Installer {
  protection = $state({ passphrase: "", confirmation: "" });
  state = $state<State | null>(null);
  draft = $state<Draft | null>(null);
  locked = $state(false);
  ended = $state(false);
  wait = $state(0);
  lost = $state(false);
  private language = $state(preferred());
  // The kiosk on the server's screen has the token in its address.
  private token = /^#setup=(\d+)$/.exec(location.hash)?.[1];

  t = (key: string, args?: Record<string, string | number>): string => say(this.draft?.language ?? this.language, key, args);

  text = (text: Text): string => {
    const args = Object.fromEntries(text.args);
    return this.t(text.key, args);
  };

  get tag(): string {
    return this.draft?.language ?? this.language;
  }

  async start(): Promise<void> {
    if (this.token) {
      history.replaceState(null, "", "/");
      // Signed in first, or the server's screen would ask for its own code for a moment.
      await this.enter(this.token).catch(() => {});
    }
    for (;;) {
      await this.look();
      await new Promise((resolve) => setTimeout(resolve, 1000));
    }
  }

  private async look(): Promise<void> {
    try {
      this.take(await ask("state"));
      if (this.locked && this.token) await this.enter(this.token);
      this.lost = false;
    } catch {
      this.lost = true;
    }
  }

  private take({ status, body }: Reply): void {
    if (status === 401) {
      this.ended ||= this.state !== null;
      this.locked = true;
      this.state = null;
      this.protection = { passphrase: "", confirmation: "" };
      this.draft = null;
      this.wait = Number(body?.wait ?? 0);
    } else if (status === 200 && body?.phase) {
      const next = body as State;
      const back = next.phase.name === "choosing" && this.state?.phase.name !== "choosing";
      if (!this.draft || back) {
        this.draft = $state.snapshot(next.draft) as Draft;
        if (!next.here && this.draft.page === "") {
          this.draft.language = this.language;
          this.draft.timeZone = browserTimeZone();
        }
      }
      this.locked = false;
      if (next.phase.name !== "choosing") this.protection = { passphrase: "", confirmation: "" };
      if (this.draft.page === "review" && !next.tpm && this.draft.encrypted && !this.protection.passphrase) this.draft.page = "protection";
      this.state = next;
    }
  }

  async enter(code: string): Promise<boolean> {
    const reply = await ask("session", { code });
    if (reply.status !== 200) {
      this.take(reply);
      return false;
    }
    this.ended = false;
    this.take(await ask("state"));
    return true;
  }

  async tell(action: string, body: unknown = {}): Promise<Text | null> {
    try {
      const reply = await ask(action, body);
      if (reply.status === 409) return (reply.body as { problem: Text }).problem;
      this.take(reply);
      return reply.status === 200 ? null : { key: "problem-request", args: [] };
    } catch {
      this.lost = true;
      return { key: "lost", args: [] };
    }
  }

  async suggestedName() {
    const reply = await ask("suggest").catch(() => null);
    return typeof reply?.body?.name === "string" ? reply.body.name : null;
  }

  async go(page: Page): Promise<Text | null> {
    if (!this.draft) return null;
    this.draft.page = page;
    return this.tell("draft", this.draft);
  }
}

export const installer = new Installer();
