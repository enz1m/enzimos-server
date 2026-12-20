import test from "node:test";
import assert from "node:assert/strict";
import { dropped, picked, transfer } from "../src/lib/files/transfers.ts";

const file = path => ({name: path.split("/").at(-1), webkitRelativePath: path});

async function run(items, conflict) {
  const calls = [], errors = [], progress = [];
  const api = {
    async mkdir(share, path, name) {
      calls.push(["mkdir", share, path, name]);
      if (name === conflict) throw new Error("exists");
    },
    async upload(share, path, file, report) {
      calls.push(["upload", share, path, file.name]);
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
    ["mkdir", "photos", "inbox", "trip"],
    ["mkdir", "photos", "inbox/trip", "a"],
    ["upload", "photos", "inbox/trip/a", "x"],
    ["upload", "photos", "inbox/trip/a", "y"],
    ["mkdir", "photos", "inbox/trip", "b"],
    ["upload", "photos", "inbox/trip/b", "x"],
  ]);
  assert.deepEqual(progress.at(-1), ["trip/b/x", 1]);
});

test("a conflicting folder blocks every descendant without affecting siblings", async () => {
  const {calls, errors} = await run(picked(["old/a", "old/b/c", "new", "../outside"].map(file)), "old");
  assert.deepEqual(errors, ["old", "../outside"]);
  assert.deepEqual(calls, [["mkdir","photos","inbox","old"], ["upload","photos","inbox","new"]]);
});

test("a drop consumes every directory batch including empty folders and loose files", async () => {
  const folder = (name, ...batches) => ({isDirectory:true, name, createReader: () => ({readEntries: cb => cb(batches.shift() ?? [])})});
  const leaf = name => ({isFile:true, name, file: cb => cb({name})});
  const entries = [folder("été", [folder("empty")], [leaf("pic")]), leaf("note")];
  const items = await dropped({items: entries.map(entry => ({kind:"file", webkitGetAsEntry:()=>entry}))});
  assert.deepEqual((await run(items)).calls, [
    ["mkdir","photos","inbox","été"], ["mkdir","photos","inbox/été","empty"],
    ["upload","photos","inbox/été","pic"], ["upload","photos","inbox","note"],
  ]);
});
