import test from "node:test";
import assert from "node:assert/strict";
import {
  filterAccounts,
  sortAccounts,
  userNeedsSetup,
  userShares,
  buildUserShareUpdate,
  buildGroupShareUpdate,
  buildMembershipUpdate,
  groupNameValid,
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
    groups: [],
    effective: [
      { user: "anna", level: "write", reason: { kind: "direct" } },
      { user: "ben", level: "read", reason: { kind: "public" } },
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
    groups: [{ group: "a1", level: "read" }],
    effective: [
      { user: "anna", level: "read", reason: { kind: "direct" } },
      { user: "ben", level: "none", reason: { kind: "unlisted" } },
    ],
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
    userShares("anna", SHARES).map((g) => `${g.share.name}:${g.access.level}`),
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

  const roReq = buildUserShareUpdate(SHARES[1], "ben", "read");
  assert.equal(roReq.params.dataset, undefined);
  assert.deepEqual(roReq.params.access, [
    { user: "anna", level: "read" },
    { user: "ben", level: "read" },
  ]);
});

test("choosing a level on a public share makes it restricted, and removing an entry does not", () => {
  assert.equal(buildUserShareUpdate(SHARES[0], "ben", "none").params.guest, null);
  assert.equal(buildUserShareUpdate(SHARES[0], "ben", "read").params.guest, null);
  const removed = buildUserShareUpdate(SHARES[0], "ben", "");
  assert.equal(removed.params.guest, "read");
  assert.deepEqual(removed.params.access, [{ user: "anna", level: "write" }]);
  assert.equal(buildGroupShareUpdate(SHARES[0], "a1", "read").params.guest, null);
  assert.equal(buildGroupShareUpdate(SHARES[0], "a1", "none").params.guest, "read");
});

test("changing one entry keeps the groups, and changing a group keeps the people", () => {
  assert.deepEqual(buildUserShareUpdate(SHARES[1], "ben", "none").params.groups, [{ group: "a1", level: "read" }]);
  const update = buildGroupShareUpdate(SHARES[1], "a2", "read");
  assert.deepEqual(update.params.access, SHARES[1].access);
  assert.deepEqual(update.params.groups, [
    { group: "a1", level: "read" },
    { group: "a2", level: "read" },
  ]);
  assert.deepEqual(buildGroupShareUpdate(SHARES[1], "a1", "none").params.groups, []);
});

test("membership updates keep the group's name and its other members", () => {
  const family = { id: "a1", name: "Family", members: ["anna"] };
  assert.deepEqual(buildMembershipUpdate(family, "ben", true).params, { id: "a1", name: "Family", members: ["anna", "ben"] });
  assert.deepEqual(buildMembershipUpdate(family, "anna", false).params.members, []);
  assert.equal(groupNameValid("Család"), true);
  assert.equal(groupNameValid("  "), false);
  assert.equal(groupNameValid("x".repeat(41)), false);
});
