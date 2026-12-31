import test from "node:test";
import assert from "node:assert/strict";
import {
  shareableDataset,
  draftFromShare,
  unmatchedAccess,
  isShareDirty,
  buildFolderShareRequest,
  buildShareRequest,
  hasWriter,
  nfsConflict,
  gettingReady,
  smartShares,
  suggested,
} from "../src/lib/storage/shares.ts";

test("share candidates exclude private workload trees", () => {
  const names = ["tank/app-gotify", "tank/app-gotify/data", "tank/docker", "tank/vms", "tank/vm-library", "tank/vm-backups", "tank/photos", "tank/photos/app-album"];
  assert.deepEqual(names.filter(shareableDataset), ["tank/photos", "tank/photos/app-album"]);
});

const ACCOUNTS = [
  { name: "anna", role: "admin", totpEnabled: true, sharePassword: true, uid128: "u1", avatarUrl: "/api/v1/accounts/anna/avatar" },
  { name: "ben", role: "member", totpEnabled: false, sharePassword: true, uid128: "u2" },
  { name: "clara-jane", role: "member", totpEnabled: true, sharePassword: true, uid128: "u3" },
  { name: "david", role: "member", totpEnabled: false, sharePassword: false, uid128: "u4" },
  { name: "elena", role: "member", totpEnabled: true, sharePassword: true, uid128: "u5" },
];

const direct = (access) => access.map((a) => ({ ...a, reason: { kind: "direct" } }));
const RAW = {
  disks: [],
  imports: [],
  pools: [
    {
      name: "tank",
      kind: "zfs",
      layout: "mirror",
      health: "online",
      sizeBytes: 12e12,
      usedBytes: 3e12,
      path: "/srv/pools/tank",
      disks: [],
      parity: null,
      checks: [],
      replaceable: [],
      vdevs: [],
      datasets: [
        { name: "tank/media", path: "/srv/pools/tank/media", usedBytes: 2_400_000_000_000, snapshotPolicy: { hourly: 0, daily: 7, weekly: 4, monthly: 6 } },
        { name: "tank/photos", path: "/srv/pools/tank/photos", usedBytes: 840_000_000_000, snapshotPolicy: { hourly: 24, daily: 30, weekly: 8, monthly: 12 } },
      ],
    },
    {
      name: "vault",
      kind: "zfs",
      layout: "mirror",
      health: "online",
      sizeBytes: 4e12,
      usedBytes: 680e9,
      path: "/srv/pools/vault",
      disks: [],
      parity: null,
      checks: [],
      replaceable: [],
      vdevs: [],
      encrypted: true,
      locked: true,
      datasets: [
        { name: "vault/docs", path: "/srv/pools/vault/docs", usedBytes: 680_000_000_000, snapshotPolicy: { hourly: 0, daily: 7, weekly: 4, monthly: 6 } },
      ],
    },
  ],
  shares: [
    {
      name: "media",
      path: "/srv/pools/tank/media",
      source: "tank/media",
      readOnly: false,
      access: [
        { user: "anna", level: "write" },
        { user: "ben", level: "read" },
        { user: "clara-jane", level: "read" },
        { user: "david", level: "read" },
        { user: "elena", level: "read" },
      ],
      nfs: { clients: ["192.168.1.0/24"], readOnly: true },
      timeMachine: null,
      guest: "read",
      previousVersions: true,
    },
    {
      name: "photos",
      path: "/srv/pools/tank/photos",
      source: "tank/photos",
      readOnly: false,
      access: [{ user: "anna", level: "write" }],
      nfs: null,
      timeMachine: { maxBytes: 1e12 },
      guest: null,
      previousVersions: true,
    },
    {
      name: "docs",
      path: "/srv/pools/vault/docs",
      source: "vault/docs",
      readOnly: false,
      access: [{ user: "anna", level: "write" }],
      nfs: null,
      timeMachine: null,
      guest: null,
      previousVersions: true,
    },
  ],
};

const STORAGE = {
  ...RAW,
  groups: [],
  shares: RAW.shares.map((s) => ({ ...s, groups: [], effective: direct(s.access) })),
};
const GROUPS = [
  { id: "a1", name: "Family", members: ["ben"] },
  { id: "a2", name: "Empty", members: [] },
];

test("draftFromShare, isShareDirty, and buildShareRequest validate edits cleanly", () => {
  const share = STORAGE.shares[0];
  const draft = draftFromShare(share, ACCOUNTS, "");
  assert.equal(isShareDirty(share, draft, ACCOUNTS), false);

  draft.previousVersions = false;
  assert.equal(isShareDirty(share, draft, ACCOUNTS), true);

  const req = buildShareRequest(draft, share);
  assert.ok(req);
  assert.equal(req.operation, "share-set");
  assert.equal(req.params.previousVersions, false);
  assert.deepEqual(req.params.nfs, { clients: ["192.168.1.0/24"], readOnly: true });

  draft.nfsClients = "0.0.0.0/0";
  assert.equal(buildShareRequest(draft, share), null);
});

test("recycle retention can be changed and explicitly disabled", () => {
  const share = {...STORAGE.shares[0], recycleDays:30};
  const draft = draftFromShare(share, ACCOUNTS, "");
  assert.equal(draft.recycleDays,"30");
  draft.recycleDays="366";
  assert.equal(buildShareRequest(draft,share),null);
  draft.recycleDays="0";
  assert.ok(isShareDirty(share,draft,ACCOUNTS));
  assert.equal(buildShareRequest(draft,share).params.recycleDays,0);
});

test("a new share is restricted and names nobody", () => {
  const draft = draftFromShare(null, ACCOUNTS, "tank/new", GROUPS);
  draft.name = "new";
  const { params } = buildShareRequest(draft, null, GROUPS);
  assert.equal(params.guest, null);
  assert.deepEqual(params.access, []);
  assert.deepEqual(params.groups, []);
});

test("restricted shares send groups and an explicit No access, public ones send neither", () => {
  const share = STORAGE.shares[1];
  const draft = draftFromShare(share, ACCOUNTS, "", GROUPS);
  draft.levels.ben = "none";
  draft.groupLevels.a1 = "write";
  assert.ok(isShareDirty(share, draft, ACCOUNTS, GROUPS));
  const { params } = buildShareRequest(draft, share, GROUPS);
  assert.deepEqual(params.access, [
    { user: "anna", level: "write" },
    { user: "ben", level: "none" },
  ]);
  assert.deepEqual(params.groups, [{ group: "a1", level: "write" }]);

  draft.visibility = "public";
  draft.anyone = "read";
  draft.tmOn = false;
  assert.equal(buildShareRequest(draft, share, GROUPS), null);
  draft.levels.anna = draft.levels.ben = "";
  draft.groupLevels.a1 = "none";
  const open = buildShareRequest(draft, share, GROUPS).params;
  assert.equal(open.guest, "read");
  assert.deepEqual(open.access, []);
  assert.deepEqual(open.groups, []);
});

test("a public share keeps its type and entries until someone changes them", () => {
  const share = STORAGE.shares[0];
  const draft = draftFromShare(share, ACCOUNTS, "", GROUPS);
  draft.previousVersions = false;
  const kept = buildShareRequest(draft, share, GROUPS).params;
  assert.equal(kept.guest, "read");
  assert.deepEqual(kept.access, share.access);

  draft.visibility = "restricted";
  const restricted = buildShareRequest(draft, share, GROUPS).params;
  assert.equal(restricted.guest, null);
  assert.deepEqual(restricted.access, share.access);
});

test("NFS refuses groups and No access because it has no sign-in", () => {
  const share = STORAGE.shares[0];
  const draft = draftFromShare(share, ACCOUNTS, "", GROUPS);
  draft.visibility = "restricted";
  assert.equal(nfsConflict(draft), false);
  draft.groupLevels.a1 = "read";
  assert.equal(nfsConflict(draft), true);
  assert.equal(buildShareRequest(draft, share, GROUPS), null);
});

test("Time Machine needs a person or a group with members who can edit", () => {
  const draft = draftFromShare(null, ACCOUNTS, "tank/tm", GROUPS);
  assert.equal(hasWriter(draft, null, GROUPS), false);
  draft.groupLevels.a2 = "write";
  assert.equal(hasWriter(draft, null, GROUPS), false);
  draft.groupLevels.a1 = "write";
  assert.equal(hasWriter(draft, null, GROUPS), true);
});

test("shared Smart Pool folders are listed by their network name with their people", () => {
  const grants = [{ nameAtGrant: "anna", edit: true }, { nameAtGrant: "ben" }];
  const folder = { name: "docs", share: "docs-media", retainedUntil: null, grants };
  const folders = [
    { ...folder, id: "a" },
    { ...folder, id: "deleted", retainedUntil: 1 },
    { ...folder, id: "private", grants: [] },
    { ...folder, id: "new", share: null },
  ];
  assert.deepEqual(smartShares([{ inventory: { name: "media", folders } }, {}]), [
    { id: "a", name: "docs-media", folder: "docs", pool: "media", people: [{ user: "anna", level: "write" }, { user: "ben", level: "read" }] },
  ]);
});

test("the page asks again only while a Smart Pool is getting ready", () => {
  const ready = { recordState: "enrolled", inventory: { folders: [] } };
  assert.equal(gettingReady([{ recordState: "notAnswering" }, ready]), true);
  assert.equal(gettingReady([{ ...ready, recordState: "opening" }]), true);
  assert.equal(gettingReady([{ ...ready, settling: true }]), true);
  assert.equal(gettingReady([ready, { recordState: "destroyed" }]), false);
});

test("a pool folder is shared only with people who have a share password", () => {
  const folder = { id: "f", name: "docs", pool: "p", poolName: "media", canEdit: true, grants: [] };
  const draft = { ...draftFromShare(null, ACCOUNTS, "smart:f"), levels: {} };
  assert.equal(buildFolderShareRequest(draft, folder, ACCOUNTS), null);
  draft.levels = { ben: "write", elena: "read" };
  const { params } = buildFolderShareRequest(draft, folder, ACCOUNTS);
  assert.deepEqual([params.users, params.editors], [["ben", "elena"], ["ben"]]);
  draft.levels.david = "read";
  assert.equal(buildFolderShareRequest(draft, folder, ACCOUNTS), null);
});

test("unlisted access survives unrelated changes until explicitly removed", () => {
  const access = [{ user: "robin", level: "none" }, { user: "sky", level: "write" }];
  const share = { ...STORAGE.shares[1], access, groups: [] };
  const draft = draftFromShare(share, ACCOUNTS, "");
  draft.previousVersions = !draft.previousVersions;
  assert.deepEqual(buildShareRequest(draft, share).params.access, access);
  draft.levels.robin = "";
  assert.deepEqual(buildShareRequest(draft, share).params.access, access.slice(1));
  const grants = [{ nameAtGrant: "anna", accountUid: "old", edit: true }];
  assert.deepEqual(unmatchedAccess(grants, ACCOUNTS, (g, a) => g.accountUid === a.uid128), grants);
});

test("a restored folder is offered only to the earlier people who are here", () => {
  const people = [{ name: "anna", edit: false }, { name: "robin", edit: true }];
  assert.deepEqual(suggested(people, ACCOUNTS), { here: people.slice(0, 1), absent: ["robin"] });
});
