# Managing striped Safe folders

Three to 32 equal logical members, Btrfs RAID10 data, RAID1C3 metadata and system chunks.
Keep the existing Safe preset. Do not silently reinterpret its old RAID1
areas. The management reader requires an explicit marker.

## Release sequence

1. Ship management first. Add an optional area marker with a nested
   `min_reader` of 5 and a distinct striped profile. Omit the field for
   existing records. Preserve the v4 envelope and byte encoding. The current
   v4 strict decoder detects the nested floor on unknown fields and requests
   a newer reader. Include the marker in the plan, journal and replay before
   formatting. A missing marker, mixed profile or unsupported geometry must
   prevent writes. This release creates only existing profiles.
2. Starting with update 18, new Safe areas use all four or five selected
   disks when equal growth steps preserve the full ordinary Safe pair
   budget. Otherwise use ordinary Safe. Refuse an explicit selection that
   cannot fit on every disk. Existing areas keep their original profile. Growing a striped area extends
   the same members. Move to a new area to use a different set of disks.
   Require a confirmed boot on the official channel, no pending update,
   and either no rollback target or a recorded restore image from update
   17 or newer. Recheck before formatting. Skipping update 17 leaves
   ordinary Safe available until the next compatible restore point.
3. Keep reader support in later releases and recovery images. Validate the
   update path separately from pool activation. No automatic balance,
   conversion of existing data, or rejection of an OS update merely because
   an old restore point exists.

## Management invariants

Check device identities, sizes and every chunk before opening. The mounted
ioctl and printed trees preserve stripe order. Pair consecutive stripe entries
within each RAID10 chunk. Each member holds the logical length divided by the
number of pairs. Two-stripe chunks are valid even with four disks. Moving to
three members requires relocation, sufficient free runs and RAID1C3 metadata.

Keep the normal wait for an absent member. With one disk gone, continue
editing after the usual Safe decision and write checks. With two gone, verify
all pairs before offering read-only copies. Report uncovered pairs by disk
identity. An incomplete tree is never permission to discard a home. Keep
narrow chunks after replacement. A move to another home preserves grants
and restore points and keeps the original grant-free for the retention period.

After removal to three members, losing another disk leaves two copies
available for new data but no way to allocate three-copy metadata. Require
the metadata charge and reserve to fit existing chunks. With three live
members, check contiguous room for the shortfall on each leg. A file limit
cannot override this check.

During an interrupted grow, match each device to its recorded identity,
original size and both steps of the pending plan. Bound stripe ends by the
verified filesystem size on that device. An extended logical volume alone
does not authorize allocation beyond the record.

## Qualification

Run the test reader on an actual four-member 32 GiB per disk dump with
`STRIPED_TREE=/path/to/tree cargo test -p enzimos-server-system --lib inspect_disposable_tree -- --ignored`.
Use a disposable system image for restart and interruption tests. Verify
cold small-file performance, rollback and recovery before release. Never
enable creation merely because a benchmark passed.
