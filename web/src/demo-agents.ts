import type { AgentOverview } from "./lib/api/generated/AgentOverview";
import type { ActivityEntry } from "./lib/overview/activity";

const now = Math.floor(Date.now() / 1000);

// Every level, although the server offers only those it has tools for.
export const aiAgents: AgentOverview = {
  enabled: true,
  address: "https://demo1.local/mcp",
  levels: ["look", "everyday", "manage"],
  sandboxes: false,
  connections: [
    { id: "a", name: "Claude Code", account: "anna", mine: true, access: { level: "everyday", sandboxes: false }, expiresAt: now + 88 * 86400, lastUsed: now - 130, lastAddress: "192.168.1.24" },
    { id: "b", name: "Codex", account: "ben", mine: false, access: { level: "look", sandboxes: false }, expiresAt: now + 13 * 86400, lastUsed: null, lastAddress: null },
  ],
};

const entry = (ago: number, action: string, actor: string | null, agent: string | null = null, outcome = "ok", detail: string | null = null): ActivityEntry =>
  ({ at: now - ago * 60, actor, action, outcome, agent, detail });
export const activityLog: ActivityEntry[] = [
  entry(4, "agent-use", "anna", "Claude Code"),
  entry(6, "app-control", "anna", "Claude Code", "submitted", "restart Immich"),
  entry(9, "app-control", "anna", "Claude Code", "refused", "stop Tailscale"),
  entry(38, "app-install", "anna", null, "submitted"),
  entry(41, "sign-in", "anna"),
  entry(95, "sign-in", null, null, "wrong-password"),
  entry(1500, "agent-connect", "anna", "Claude Code"),
  entry(1501, "agent-allow", "anna", "Claude Code"),
  entry(1720, "vm-start", "ben"),
  entry(1730, "sign-in", "ben"),
  entry(3100, "backup-run", "anna", null, "failed"),
  entry(4400, "app-update", "automatic updates", null, "submitted"),
];
