import test from "node:test";
import assert from "node:assert/strict";
import {
  filterAccounts,
  sortAccounts,
  userNeedsSetup,
  userShares,
  buildUserShareUpdate,
} from "../src/lib/account/users.ts";

const ACCOUNTS = [
  { name: "clara", role: "member", totpEnabled: true, sharePassword: true, uid128: "u3" },
  { name: "ben", role: "admin", totpEnabled: true, sharePassword: true, uid128: "u2" },
  { name: "david", role: "member", totpEnabled: false, sharePassword: false, uid128: "u4" },
  { name: "anna", role: "admin", totpEnabled: true, sharePassword: true, uid128: "u1" },
];

const SHARES = [
  {
    name: "media",
    path: "/srv/pools/tank/media",
    source: "tank/media",
    readOnly: false,
    access: [
      { user: "anna", level: "write" },
      { user: "ben", level: "read" },
    ],
    nfs: { clients: ["192.168.1.0/24"], readOnly: true },
    timeMachine: null,
    guest: "read",
    previousVersions: true,
  },
  {
    name: "archive",
    path: "/srv/imports/old/archive",
    source: "old/archive",
    readOnly: true,
    access: [{ user: "anna", level: "read" }],
    nfs: null,
    timeMachine: null,
    guest: null,
    previousVersions: false,
  },
];

test("sortAccounts puts current user first, then admins, then members alphabetically", () => {
  assert.deepEqual(
    sortAccounts(ACCOUNTS, "anna").map((a) => a.name),
    ["anna", "ben", "clara", "david"],
  );
});

test("filterAccounts and userNeedsSetup filter by role, setup status, and query", () => {
  assert.equal(userNeedsSetup(ACCOUNTS[2]), true);
  assert.equal(userNeedsSetup(ACCOUNTS[0]), false);
  assert.deepEqual(filterAccounts(ACCOUNTS, "", "admins").map((a) => a.name), ["ben", "anna"]);
  assert.deepEqual(filterAccounts(ACCOUNTS, "", "needsSetup").map((a) => a.name), ["david"]);
  assert.deepEqual(filterAccounts(ACCOUNTS, "clar", "all").map((a) => a.name), ["clara"]);
});

test("userShares and buildUserShareUpdate preserve other grants and share settings", () => {
  assert.deepEqual(
    userShares("anna", SHARES).map((g) => `${g.share.name}:${g.level}`),
    ["media:write", "archive:read"],
  );

  const req = buildUserShareUpdate(SHARES[0], "ben", "write");
  assert.equal(req.operation, "share-set");
  assert.deepEqual(req.params.access, [
    { user: "anna", level: "write" },
    { user: "ben", level: "write" },
  ]);
  assert.deepEqual(req.params.nfs, SHARES[0].nfs);
  assert.equal(req.params.previousVersions, true);
  assert.equal(req.params.guest, "read");

  const roReq = buildUserShareUpdate(SHARES[1], "ben", "read");
  assert.equal(roReq.params.dataset, undefined);
  assert.deepEqual(roReq.params.access, [
    { user: "anna", level: "read" },
    { user: "ben", level: "read" },
  ]);
});
