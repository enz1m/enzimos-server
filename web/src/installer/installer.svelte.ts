import { preferred, say, type Text } from "./texts";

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
};

export type Network = { mode: "automatic" } | { mode: "fixed"; address: string; gateway: string; dns: string[] };

export type Page = "" | "start" | "disk" | "server" | "review";

export type Draft = { language: string; keyboard: string; disk: string; hostname: string; network: Network; page: Page };

export type Phase =
  | { name: "choosing" }
  | { name: "countdown"; seconds: number; from: string }
  | { name: "installing"; step: string; percent: number }
  | { name: "failed"; step: string; changed: boolean; text: Text | null; detail: string }
  | { name: "done"; tpm: boolean; fingerprint: string | null; keyWritten: boolean; recoveryKey: string | null }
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
  /** On the server's own screen, not on another computer. */
  here: boolean;
  way: "screen" | "web" | "text";
  phase: Phase;
  draft: Draft;
  disks: Disk[];
  tpm: boolean;
  networkLength: number;
  steps: string[];
  addresses: string[];
  languages: { tag: string; name: string }[];
  keyboards: { id: string; name: string }[];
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

/** What the installer on the server says, asked again every second. */
class Installer {
  state = $state<State | null>(null);
  draft = $state<Draft | null>(null);
  /** No session: the code has to be entered. */
  locked = $state(false);
  /** There was a session, which ended. */
  ended = $state(false);
  wait = $state(0);
  lost = $state(false);
  private language = $state(preferred());
  // The kiosk on the server's screen has the token in its address.
  private token = /^#setup=(\d+)$/.exec(location.hash)?.[1];

  t = (key: string, args?: Record<string, string | number>): string => say(this.draft?.language ?? this.language, key, args);

  /** A message from the server, in the language of the page. */
  text = (text: Text): string => {
    const args = Object.fromEntries(text.args);
    return this.t(text.key, args);
  };

  get tag(): string {
    return this.draft?.language ?? this.language;
  }

  async start(): Promise<void> {
    if (this.token) history.replaceState(null, "", "/");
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
      this.draft = null;
      this.wait = Number(body?.wait ?? 0);
    } else if (status === 200 && body?.phase) {
      const next = body as State;
      const back = next.phase.name === "choosing" && this.state?.phase.name !== "choosing";
      if (!this.draft || back) this.draft = $state.snapshot(next.draft) as Draft;
      if (!next.here && this.draft.page === "") this.draft.language = this.language;
      this.locked = false;
      this.state = next;
    }
  }

  /** False when the code was wrong. */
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

  /** Asks the server to do something. Answers with what is wrong, if anything. */
  async tell(action: string, body: unknown = {}): Promise<Text | null> {
    try {
      const reply = await ask(action, body);
      if (reply.status === 409) return (reply.body as { problem: Text }).problem;
      this.take(reply);
      return null;
    } catch {
      this.lost = true;
      return { key: "lost", args: [] };
    }
  }

  /** Keeps the answers on the server and turns to another page. */
  async go(page: Page): Promise<Text | null> {
    if (!this.draft) return null;
    this.draft.page = page;
    return this.tell("draft", this.draft);
  }
}

export const installer = new Installer();
