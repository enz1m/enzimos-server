import type { Sandbox } from "./lib/api/generated/Sandbox";
import type { SandboxesOverview } from "./lib/api/generated/SandboxesOverview";
import type { SandboxSource } from "./lib/sandboxes/source";

const now = Math.floor(Date.now() / 1000);
const MINUTE = 60;
const DAY = 86400;

const base: Sandbox = {
  id: "aaaaaaaa", name: "photo-site", phase: "running", problem: null, owner: null, agent: null, cpus: 2, memoryMib: 4096, diskGib: 20, reach: "internet",
  image: "20261222-6e636e5b", idleMinutes: 30, keepDays: 3, createdAt: now - 40 * MINUTE, startedAt: now - 40 * MINUTE,
  stopsAt: now + 30 * MINUTE, deletedAt: null, waitsForInternet: false, storageMib: 5120,
  load: { cpuPercent: 71, memoryMib: 1640, storageMib: 5120, networkBytesPerSecond: 2_400_000 },
  hostKey: "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIExample", keys: [],
};
const stopped = { phase: "stopped", startedAt: null, stopsAt: null, load: null } as const;
const sandboxes: Sandbox[] = [
  { ...base, owner: "a1", agent: "Claude Code", keys: [
    { fingerprint: "SHA256:lcJ1Kb2wqX0mYt5vR8sZpN4dGfHu7eAiQoTx3Wn6BkE", name: "anna@laptop", account: "u1", person: "anna" },
    { fingerprint: "SHA256:b0Vd9hTzMj4cLrXe7uYkWq2nPs5gAfEoKi8xNv3RtJw", name: "photo-site", account: null, person: null },
  ] },
  { ...base, id: "bbbbbbbb", owner: "b2", agent: "Codex", name: "parser-tests", memoryMib: 2048, stopsAt: now + 12 * MINUTE, storageMib: 2048, load: { cpuPercent: 1, memoryMib: 610, storageMib: 2048, networkBytesPerSecond: 0 } },
  { ...base, ...stopped, id: "cccccccc", name: "old-branch", createdAt: now - 2 * DAY, deletedAt: now + 2 * DAY, storageMib: 4300 },
  { ...base, ...stopped, id: "dddddddd", owner: "c3", name: "try-things", createdAt: now - DAY, deletedAt: now + 3 * DAY, storageMib: 2900 },
];
const all: SandboxesOverview = {
  on: true,
  problem: null,
  host: { virtualization: true, cpus: 8, memoryMib: 32_000, storageGib: 931, freeStorageGib: 640 },
  limits: { maxRunning: 4, maxExisting: 12, maxRunningPerAgent: 3, maxExistingPerAgent: 6, maxKeepDays: 14, maxMemoryMib: 8192, maxCpus: 4, maxStorageGib: 100, homeAllowed: false },
  image: { phase: "ready", fetchedBytes: 824_286_216, bytes: 824_286_216, problem: null },
  ssh: { port: 2222, account: "enzimos-sandbox-ssh", hostKey: "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIServer", closed: false },
  sandboxes,
};

const wave = (from: number, to: number, swing: number) =>
  Array.from({ length: 120 }, (_, i) => Math.max(0, i < 42 ? from + 0.2 * swing * Math.sin(i / 3) : to + swing * Math.sin(i * 0.57) + swing * 0.6 * Math.cos(i * 0.2)));

/** A terminal with something in it, and nothing behind it. */
function demoTerminal(): WebSocket {
  const socket = { readyState: 1, send() {}, close() {} } as unknown as WebSocket;
  const lines = [
    "\x1b[1;32mdev@photo-site\x1b[0m:\x1b[1;34m~/site\x1b[0m$ npm run build",
    "", "> photo-site@1.4.0 build", "> vite build", "", "\x1b[36mvite v7.1.0\x1b[0m building for production...", "\x1b[32m✓\x1b[0m 412 modules transformed.",
    "dist/index.html        \x1b[2m 0.61 kB\x1b[0m", "dist/assets/index.css  \x1b[2m18.20 kB\x1b[0m", "dist/assets/index.js   \x1b[2m96.40 kB\x1b[0m",
    "\x1b[32m✓ built in 2.31s\x1b[0m", "\x1b[1;32mdev@photo-site\x1b[0m:\x1b[1;34m~/site\x1b[0m$ ",
  ];
  setTimeout(() => socket.onmessage?.(new MessageEvent("message", { data: new TextEncoder().encode(lines.join("\r\n")).buffer })), 0);
  return socket;
}

/** The Developer page's screens, by the demo page's `?screen=`. */
export function demoSandboxes(screen: string): SandboxSource {
  const overview: SandboxesOverview = {
    ...all,
    on: !["developer-off", "developer-kept", "developer-novirt"].includes(screen),
    host: { ...all.host, virtualization: screen !== "developer-novirt" },
    image: screen === "developer-fetching" ? { ...all.image, phase: "fetching", fetchedBytes: 291_000_000 } : all.image,
    sandboxes:
      screen === "developer-kept" ? sandboxes.map((s) => ({ ...s, ...stopped, deletedAt: null }))
      : ["developer-off", "developer-novirt", "developer-empty", "developer-fetching"].includes(screen) ? []
      : screen === "sandbox-offline" ? sandboxes.map((s) => ({ ...s, waitsForInternet: s.startedAt !== null }))
      : sandboxes,
  };
  const done = async () => {};
  const cpu = wave(3, 70, 12), memory = wave(500, 1640, 90), storage = wave(4100, 5120, 20), network = wave(40_000, 2_000_000, 1_500_000);
  return {
    overview: async () => overview,
    configure: done,
    turnOff: done,
    stopAll: done,
    deleteAll: done,
    fetchImage: done,
    create: async () => ({ id: base.id }),
    change: done,
    start: done,
    stop: done,
    remove: done,
    terminal: async () => demoTerminal(),
    ssh: async () => ({
      config: "Host photo-site\n  User ubuntu\n  HostKeyAlias sandbox-aaaaaaaa\n  ForwardAgent no\n  ProxyCommand ssh -T -p 2222 enzimos-sandbox-ssh@tower.local aaaaaaaa\n",
      knownHosts: `[tower.local]:2222 ${all.ssh.hostKey}\nsandbox-aaaaaaaa ${base.hostKey}\n`,
    }),
    addKey: done,
    removeKey: done,
    page: async () => ({ url: "about:blank" }),
    ports: async () => [{ port: 5173, program: "node" }, { port: 5432, program: "postgres" }, { port: 8080, program: "docker-proxy" }],
    loads: async () => ({
      samples: cpu.map((cpuPercent, i) => ({ cpuPercent, memoryMib: memory[i], storageMib: storage[i], networkBytesPerSecond: network[i] })),
      networkBytes: 3_100_000_000,
    }),
  };
}
