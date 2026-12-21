import test from "node:test";
import assert from "node:assert/strict";
import {
  shareableDataset,
  accountInitials,
  accountAvatarUrl,
  stackedAccessUsers,
  filterShares,
  draftFromShare,
  isShareDirty,
  buildShareRequest,
  shareUsedBytes,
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

const STORAGE = {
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

test("stackedAccessUsers caps visible avatars and reports +N overflow with avatarUrl fallback", () => {
  const stack = stackedAccessUsers(STORAGE.shares[0], ACCOUNTS, 3);
  assert.equal(stack.visible.length, 3);
  assert.equal(stack.overflow, 2);
  assert.equal(stack.total, 5);
  assert.equal(stack.visible[0].avatarUrl, "/api/v1/accounts/anna/avatar");
  assert.equal(stack.visible[1].avatarUrl, null);
  assert.equal(stack.visible[2].initials, "CJ");
  assert.equal(accountInitials("anna"), "AN");
  assert.equal(accountAvatarUrl(ACCOUNTS[0]), "/api/v1/accounts/anna/avatar");
  assert.equal(accountAvatarUrl(ACCOUNTS[1]), null);
});

test("filterShares filters by protocol, attention (locked/guest), and query", () => {
  assert.deepEqual(filterShares(STORAGE.shares, STORAGE, "", "nfs").map((s) => s.name), ["media"]);
  assert.deepEqual(filterShares(STORAGE.shares, STORAGE, "", "timeMachine").map((s) => s.name), ["photos"]);
  assert.deepEqual(filterShares(STORAGE.shares, STORAGE, "", "attention").map((s) => s.name), ["media", "docs"]);
  assert.deepEqual(filterShares(STORAGE.shares, STORAGE, "vault", "all").map((s) => s.name), ["docs"]);
  assert.equal(shareUsedBytes(STORAGE.shares[0], STORAGE), 2_400_000_000_000);
});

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

  // Invalid NFS CIDR returns null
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
