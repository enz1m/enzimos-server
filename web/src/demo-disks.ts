import {smartDemo} from "./demo-smart";
// SMART reports, disk check settings and burn-ins for the demo screens,
// answered in place of the server's API.
import { power, ups, upsOff } from "./demo-power";
import { devices } from "./demo-devices";
const now = Math.floor(Date.now() / 1000);

const smart = {
  available: true,
  temperature: 36,
  powerOnHours: 18422,
  shortMinutes: 2,
  longMinutes: 1176,
  canTest: true,
  testRemainingPercent: null,
  tests: [
    { kind: "Short offline", result: "Completed without error", passed: true, hours: 18402 },
    { kind: "Extended offline", result: "Completed without error", passed: true, hours: 17950 },
    { kind: "Short offline", result: "Completed without error", passed: true, hours: 17898 },
  ],
  attributes: [
    { id: 1, name: "Raw Read Error Rate", value: 100, worst: 100, threshold: 16, raw: "0" },
    { id: 5, name: "Reallocated Sector Ct", value: 100, worst: 100, threshold: 5, raw: "0" },
    { id: 9, name: "Power On Hours", value: 98, worst: 98, threshold: 0, raw: "18422" },
    { id: 12, name: "Power Cycle Count", value: 100, worst: 100, threshold: 0, raw: "41" },
    { id: 194, name: "Temperature Celsius", value: 166, worst: 133, threshold: 0, raw: "36 (Min/Max 19/48)" },
    { id: 197, name: "Current Pending Sector", value: 100, worst: 100, threshold: 0, raw: "0" },
    { id: 198, name: "Offline Uncorrectable", value: 100, worst: 100, threshold: 0, raw: "0" },
    { id: 199, name: "UDMA CRC Error Count", value: 200, worst: 200, threshold: 0, raw: "0" },
  ],
};

const zero = { reallocated: 0, pending: 0, uncorrectable: 0, crcErrors: 0, mediaErrors: 0 };
const burnIns = [
  { disk: "wwn-ZGY9T1U2", model: "ST4000VN008", serial: "ZGY9T1U2", sizeBytes: 4e12, mode: "write", started: now - 19 * 3600, phase: "badblocks", percent: 62, badBlocks: 0, before: zero, detail: "" },
  { disk: "wwn-ZGY9V3W4", model: "ST4000VN008", serial: "ZGY9V3W4", sizeBytes: 4e12, mode: "write", started: now - 4 * 86400, phase: "done", percent: 100, badBlocks: 0, before: zero, after: zero, smartTest: "passed", finished: now - 2 * 86400, result: "passed", detail: "No bad blocks, no worn sectors, and the disk's own test passed." },
];

const screen = new URLSearchParams(location.search).get("screen") ?? "";

const answers: [RegExp, unknown][] = [
  [/\/api\/v1\/settings\/ups$/, screen === "settings-power-off" ? upsOff : ups],
  [/\/api\/v1\/settings\/power$/, power],
  [/\/api\/v1\/devices$/, devices],
  [/\/api\/v1\/storage\/disks\/[^/]+\/smart$/, smart],
  [/\/api\/v1\/storage\/smart-settings$/, { short: "weekly", long: "monthly", hddWarning: 45, hddCritical: 55, ssdWarning: 60, ssdCritical: 70 }],
  [/\/api\/v1\/storage\/burn-ins$/, burnIns],
  [/\/api\/v1\/alerts\/settings$/, { summaryHour: 7 }],
  [/\/api\/v1\/keys$/, []],
  [/\/api\/v1\/settings\/way-back$/, { enabled: true, onlyAdministrator: true }],
  [/\/api\/v1\/auth\/oidc$/, { enabled: false, wayBack: screen !== "login-forgot-off" }],
  [/\/api\/v1\/settings\/oidc$/, {
    issuer: "https://id.example.com", origin: "https://demo1.local", clientId: "demo1", secret: "", scopes: "openid profile email",
    claim: "groups", adminValue: "server-admins", memberValue: "server-users", autoCreate: false, links: [{ subject: "00f26721", account: "anna" }],
  }],
];

const automation: Record<string, unknown> = {
  "custom-list": { apps: [], pools: ["tank"], shares: [], enabled: true },
  list: {
    actor: "anna", enabled: true, zone: "Europe/Dublin",
    scripts: [{
      id: "1", generation: "1", digest: "", armed: false, next: null,
      draft: { name: "Disk check", mode: "root", source: "#!/bin/bash\ndf -h /srv/pools | tail -n +2", cron: "0 2 * * *", zone: "Europe/Dublin" },
    }],
  },
  history: [],
};

/** Answers the demo's API calls for these pages; everything else fails as usual. */
export function answerDemoCalls() {
  const real = window.fetch.bind(window);
  window.fetch = async (input: RequestInfo | URL, init?: RequestInit) => {
    const url = typeof input === "string" ? input : input instanceof URL ? input.pathname : input.url;
    const path = url.split("?")[0];
    if (path.startsWith("/api/v1/storage/smart-pools") || path.startsWith("/api/v1/operations")) return smartDemo(path,init);
    if (path === "/api/v1/storage/mounts") {
      return new Response(JSON.stringify({ mounts: [], disks: [] }), { status: 200, headers: { "Content-Type": "application/json" } });
    }
    if (path === "/api/v1/automation") {
      const { action } = JSON.parse(String(init?.body));
      return new Response(JSON.stringify(automation[action] ?? { id: "1", challenge: "demo" }), { status: 200, headers: { "Content-Type": "application/json" } });
    }
    const hit = answers.find(([pattern]) => pattern.test(path));
    if (hit && (!init?.method || init.method === "GET")) {
      return new Response(JSON.stringify(hit[1]), { status: 200, headers: { "Content-Type": "application/json" } });
    }
    return real(input, init);
  };
}
