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
await import("./custom-apps-component.mjs");
console.log("Custom import checks passed");
