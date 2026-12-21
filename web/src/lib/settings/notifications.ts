export type AgentField = {
  key: string;
  secret?: boolean;
  optional?: boolean;
  options?: string[];
  placeholder?: string;
};

export const AGENT_FIELDS: Record<string, AgentField[]> = {
  smtp: [
    { key: "host", placeholder: "smtp.example.com" },
    { key: "port", optional: true, placeholder: "587" },
    { key: "security", options: ["starttls", "tls", "none"] },
    { key: "user", optional: true },
    { key: "password", secret: true, optional: true },
    { key: "from", placeholder: "server@example.com" },
    { key: "to", placeholder: "you@example.com" },
  ],
  ntfy: [
    { key: "server", placeholder: "https://ntfy.sh" },
    { key: "topic" },
    { key: "token", secret: true, optional: true },
  ],
  gotify: [
    { key: "server", placeholder: "https://gotify.example.com" },
    { key: "token", secret: true },
  ],
  pushover: [
    { key: "user", secret: true },
    { key: "token", secret: true },
  ],
  discord: [{ key: "url", secret: true, placeholder: "https://discord.com/api/webhooks/…" }],
  telegram: [
    { key: "token", secret: true, placeholder: "123456:ABC…" },
    { key: "chat" },
  ],
  slack: [{ key: "url", secret: true, placeholder: "https://hooks.slack.com/services/…" }],
  webhook: [
    { key: "url", placeholder: "https://example.com/hook" },
    { key: "secret", secret: true, optional: true },
  ],
};

export const AGENT_KINDS = Object.keys(AGENT_FIELDS);
export const LAN_AGENT_KINDS = new Set(["smtp", "ntfy", "gotify", "webhook"]);

export function buildAgentConfig(
  kind: string,
  initial?: Record<string, unknown>,
): Record<string, string> {
  return Object.fromEntries(
    (AGENT_FIELDS[kind] ?? []).map((f) => [
      f.key,
      typeof initial?.[f.key] === "string"
        ? (initial[f.key] as string)
        : f.options
          ? f.options[0]
          : "",
    ]),
  );
}
