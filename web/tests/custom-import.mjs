import assert from "node:assert/strict";
import { parse, full } from "../src/pages/apps/import.ts";
const convert = raw => parse(raw, "Example", "tank");
const run = convert("docker run -d -p 8080:8080 busybox:1.37 httpd -f -p 8080 -h /tmp");
const compose = convert(`services:
  app:
    image: busybox:1.37
    command: [httpd, -f, -p, "8080", -h, /tmp]
    ports: ["8080:8080"]`);
assert.deepEqual(run.stack, compose.stack);
assert.equal(full(run.stack.services.app), false);
const elevated = convert("docker run -v /var/run/docker.sock:/var/run/docker.sock -e API_KEY=sentinel busybox");
assert.ok(full(elevated.stack.services.app));
assert.ok(!JSON.stringify(elevated).includes("sentinel"));
for(const raw of [
  "docker run --env-file test busybox",
  "docker run busybox && echo no",
  "services: &x {app: {image: busybox}}",
  "services: {app: {image: a, image: b}}",
  "services: {app: {image: a, cap_add: [SYS_ADMIN]}}",
  "services: {app: {image: a, volumes: [{type: bind, bind: {propagation: shared}}]}}",
  "services: {app: {image: a, environment: [__proto__=x]}}",
  "services: {app: {image: a, ports: [{target: 80, mode: host}]}}",
]) assert.throws(()=>convert(raw));
assert.equal(Object.getPrototypeOf(run.stack.services), Object.prototype);

// Relative folder conversion: shared sources must become explicit share selections, never split.
const shared = convert(`services:
  web:
    image: busybox:1.37
    volumes: ["./uploads:/uploads"]
  worker:
    image: busybox:1.37
    volumes: ["./uploads/:/work"]`);
assert.equal(shared.stack.services.web.mounts[0].kind, "share");
assert.equal(shared.stack.services.web.mounts[0].source, "");
assert.equal(shared.stack.services.worker.mounts[0].kind, "share");
assert.equal(shared.stack.services.worker.mounts[0].source, "");
assert.ok(shared.notes.some(n => n.includes("Share")));

// Relative folder conversion: reordering must never swap destinations.
const first = convert(`services:
  app:
    image: busybox:1.37
    volumes: ["./config:/config", "./data:/data"]`);
const reordered = convert(`services:
  app:
    image: busybox:1.37
    volumes: ["./data:/data", "./config:/config"]`);
assert.deepEqual(
  first.stack.services.app.mounts.map(m => [m.source, m.target]).sort(),
  [["config", "/config"], ["data", "/data"]]
);
assert.deepEqual(
  reordered.stack.services.app.mounts.map(m => [m.source, m.target]).sort(),
  [["config", "/config"], ["data", "/data"]]
);

// Replacement against prior positional mappings must show prior mappings and require explicit mapping.
const priorStack = {
  ...first.stack,
  services: {
    app: {
      ...first.stack.services.app,
      mounts: [
        { kind: "data", source: "app-1", target: "/config", readOnly: false },
        { kind: "data", source: "app-2", target: "/data", readOnly: false },
      ],
    },
  },
};
const replaced = parse(`services:
  app:
    image: busybox:1.37
    volumes: ["./data:/data", "./config:/config"]`, "Example", "tank", 42, priorStack);
assert.equal(replaced.stack.dataGib, 42);
assert.deepEqual(replaced.stack.services.app.mounts.map(m => m.source), ["", ""]);
assert.ok(replaced.notes.some(n => n.includes("app-1 → /config") && n.includes("app-2 → /data")));

// Distinct relative sources with colliding slugs require explicit names.
const colliding = convert(`services:
  app:
    image: busybox:1.37
    volumes: ["./a/b:/one", "./a-b:/two"]`);
assert.deepEqual(colliding.stack.services.app.mounts.map(m => m.source), ["", ""]);

// Reordering on replacement with unambiguous simple names keeps each folder at its destination.
const reorderedReplace = parse(`services:
  app:
    image: busybox:1.37
    volumes: ["./data:/data", "./config:/config"]`, "Example", "tank", 10, first.stack);
assert.deepEqual(
  reorderedReplace.stack.services.app.mounts.map(m => [m.source, m.target]).sort(),
  [["config", "/config"], ["data", "/data"]]
);

// Cross-service replacement: moving ./uploads from web to worker must require explicit confirmation naming web.
const webUploads = convert(`services:
  web:
    image: busybox:1.37
    volumes: ["./uploads:/uploads"]`);
const workerUploads = parse(`services:
  worker:
    image: busybox:1.37
    volumes: ["./uploads:/work"]`, "Example", "tank", 10, webUploads.stack);
assert.equal(workerUploads.stack.services.worker.mounts[0].source, "");
assert.ok(workerUploads.notes.some(n => n.includes("uploads") && n.includes("web") && n.includes("/uploads")));

// Cross-revision ambiguous slug: ./a/b -> ./a-b (and ./a-b -> ./a/b) must require explicit confirmation naming previous owner.
const slashPrior = convert(`services:
  app:
    image: busybox:1.37
    volumes: ["./a/b:/data"]`);
assert.equal(slashPrior.stack.services.app.mounts[0].source, "a-b");
const dashReplace = parse(`services:
  app:
    image: busybox:1.37
    volumes: ["./a-b:/data"]`, "Example", "tank", 10, slashPrior.stack);
assert.equal(dashReplace.stack.services.app.mounts[0].source, "");
assert.ok(dashReplace.notes.some(n => n.includes("a-b") && n.includes("app") && n.includes("/data")));

const slashReplace = parse(`services:
  app:
    image: busybox:1.37
    volumes: ["./a/b:/data"]`, "Example", "tank", 10, dashReplace.stack.services.app.mounts[0].source ? dashReplace.stack : {
  ...slashPrior.stack,
  services: {
    app: {
      ...slashPrior.stack.services.app,
      mounts: [{ kind: "data", source: "a-b", target: "/data", readOnly: false }],
    },
  },
});
assert.equal(slashReplace.stack.services.app.mounts[0].source, "");
assert.ok(slashReplace.notes.some(n => n.includes("a-b") && n.includes("app") && n.includes("/data")));

// Explicit empty command/entrypoint must remain empty, while bare docker run inherits image defaults.
const bare = convert("docker run busybox:1.37");
assert.equal(bare.stack.services.app.command, undefined);
assert.equal(bare.stack.services.app.entrypoint, undefined);
const cleared = convert(`services:
  app:
    image: busybox:1.37
    entrypoint: []
    command: []`);
assert.deepEqual(cleared.stack.services.app.entrypoint, []);
assert.deepEqual(cleared.stack.services.app.command, []);

// Restart policy notes must name the original policy and explain relaunch behavior.
const restartNo = convert("docker run --restart=no busybox:1.37");
assert.ok(restartNo.notes.some(n => n.includes("restart: no") && n.includes("clean exit") && n.includes("reboot")));
const restartFail = convert("docker run --restart=on-failure busybox:1.37");
assert.ok(restartFail.notes.some(n => n.includes("restart: on-failure") && n.includes("clean exit") && n.includes("reboot")));

await import("./custom-apps-component.mjs");
console.log("Custom import checks passed");
