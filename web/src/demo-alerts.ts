// Notification services for the demo screens.
import type { NotificationAgent } from "./lib/api/generated/NotificationAgent";

const all = ["disks", "temperature", "smart", "burn-in", "pools", "checks", "power", "apps", "updates", "backups", "devices", "system"];
export const agents: NotificationAgent[] = [
  { id: 1, name: "Anna's phone", kind: "ntfy", enabled: true, allowLocalNetwork: false, minLevel: "warning", events: [...all, "summary"], config: { server: "https://ntfy.sh", topic: "tower-7f3k2q" }, secretsSet: [] },
  { id: 2, name: "Email", kind: "smtp", enabled: true, allowLocalNetwork: false, minLevel: "error", events: all, config: { host: "smtp.fastmail.com", port: "587", security: "starttls", user: "anna@example.com", from: "tower@example.com", to: "anna@example.com" }, secretsSet: ["password"] },
  { id: 3, name: "Home Assistant", kind: "webhook", enabled: true, allowLocalNetwork: true, minLevel: "info", events: ["disks", "pools", "apps"], config: { url: "http://homeassistant.local:8123/api/webhook/tower" }, secretsSet: ["secret"], lastError: "the service answered 404" },
];
