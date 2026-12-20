import test from "node:test";
import assert from "node:assert/strict";
import { dropped, picked, transfer } from "../src/lib/files/transfers.ts";

const file = path => ({name: path.split("/").at(-1), webkitRelativePath: path});

const stage = ".enzimos-upload-folder-abc";
const staged = "inbox/" + stage;

async function run(items, conflict, failFile) {
  const calls = [], errors = [], progress = [];
  const api = {
    async startFolder(share, path, name) {
      calls.push(["start", share, path, name]);
      if (name === conflict) throw new Error("exists");
      return {stage};
    },
    async rename(share, path, name) { calls.push(["rename", share, path, name]); },
    async remove(share, paths) { calls.push(["remove", share, paths]); },
    async mkdir(share, path, name) {
      calls.push(["mkdir", share, path, name]);
      if (name === conflict) throw new Error("exists");
    },
    async upload(share, path, file, report) {
      calls.push(["upload", share, path, file.name]);
      if (file.name === failFile) throw new Error("disk full");
      report(1);
    },
  };
  await transfer(api, "photos", "inbox", items, (name, done) => progress.push([name, done]), name => errors.push(name));
  return {calls, errors, progress};
}

test("folder picker preserves parents and repeated leaf names", async () => {
  const {calls, errors, progress} = await run(picked(["trip/a/x", "trip/a/y", "trip/b/x"].map(file)));
  assert.deepEqual(errors, []);
  assert.deepEqual(calls, [
    ["start", "photos", "inbox", "trip"],
    ["mkdir", "photos", staged, "a"],
    ["upload", "photos", staged + "/a", "x"],
    ["upload", "photos", staged + "/a", "y"],
    ["mkdir", "photos", staged, "b"],
    ["upload", "photos", staged + "/b", "x"],
    ["rename", "photos", staged, "trip"],
  ]);
  assert.deepEqual(progress.at(-1), ["trip/b/x", 1]);
});

test("a conflicting folder blocks every descendant without affecting siblings", async () => {
  const {calls, errors} = await run(picked(["old/a", "old/b/c", "new", "../outside"].map(file)), "old");
  assert.deepEqual(errors, ["old", "../outside"]);
  assert.deepEqual(calls, [["start","photos","inbox","old"], ["upload","photos","inbox","new"]]);
});

test("a drop consumes every directory batch including empty folders and loose files", async () => {
  const folder = (name, ...batches) => ({isDirectory:true, name, createReader: () => ({readEntries: cb => cb(batches.shift() ?? [])})});
  const leaf = name => ({isFile:true, name, file: cb => cb({name})});
  const entries = [folder("été", [folder("empty")], [leaf("pic")]), leaf("note")];
  const items = await dropped({items: entries.map(entry => ({kind:"file", webkitGetAsEntry:()=>entry}))});
  assert.deepEqual((await run(items)).calls, [
    ["start","photos","inbox","été"], ["mkdir","photos",staged,"empty"],
    ["upload","photos",staged,"pic"], ["rename","photos",staged,"été"], ["upload","photos","inbox","note"],
  ]);
});


test("a failed file discards its staged tree and a retry publishes only at the end", async () => {
  const items = picked(["trip/a", "trip/b", "trip/c", "loose"].map(file));
  const result = await run(items, undefined, "b");
  assert.deepEqual(result.errors, ["trip/b"]);
  assert.deepEqual(result.calls, [
    ["start","photos","inbox","trip"],
    ["upload","photos",staged,"a"],
    ["upload","photos",staged,"b"],
    ["remove","photos",[staged]],
    ["upload","photos","inbox","loose"],
  ]);
  const retry = await run(items);
  assert.deepEqual(retry.calls.map(c => c[0]), ["start","upload","upload","upload","rename","upload"]);
});
