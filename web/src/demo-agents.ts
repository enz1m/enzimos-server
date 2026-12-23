import type { AgentOverview } from "./lib/api/generated/AgentOverview";

const now = Math.floor(Date.now() / 1000);

// Every level, although the server offers only those it has tools for.
export const aiAgents: AgentOverview = {
  enabled: true,
  address: "https://tower.local/mcp",
  levels: ["look", "everyday", "manage"],
  sandboxes: false,
  connections: [
    { id: "a", name: "Claude Code", account: "anna", mine: true, access: { level: "everyday", sandboxes: false }, expiresAt: now + 88 * 86400, lastUsed: now - 130, lastAddress: "192.168.1.24" },
    { id: "b", name: "Codex", account: "ben", mine: false, access: { level: "look", sandboxes: false }, expiresAt: now + 13 * 86400, lastUsed: null, lastAddress: null },
  ],
};
