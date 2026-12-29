//! Count allocated file extent items from the pinned subvolume. FIEMAP
//! can coalesce adjacent extents and st_size includes sparse holes.
use super::super::{Result, invalid, require, unavailable};
use linux_raw_sys::btrfs::{
    BTRFS_CHUNK_ITEM_KEY as CHUNK, BTRFS_CHUNK_TREE_OBJECTID as CHUNK_TREE,
    BTRFS_EXTENT_DATA_KEY as DATA, BTRFS_FIRST_CHUNK_TREE_OBJECTID as CHUNKS, btrfs_chunk as Chunk,
    btrfs_file_extent_item as Extent, btrfs_inode_item as Item, btrfs_ioctl_search_args as Args,
    btrfs_ioctl_search_header as Header, btrfs_stripe as Stripe,
};
use std::fs::File;
use std::mem::{offset_of, size_of};
use std::os::fd::AsRawFd;

/// Each page moves on by at least one item, and holds 22 chunks or 48 extents
/// if there are that many. No real list gets near this.
const PAGES: u32 = 1 << 20;

#[allow(
    unsafe_code,
    reason = "Linux Btrfs tree search uses a fixed-size in/out buffer"
)]
fn search(file: &File, tree: u64, object: u64, kind: u32, start: u64) -> Result<Args> {
    // SAFETY: Args is the kernel UAPI structure containing integers and a
    // fixed char array. Zero initializes all reserved fields. tree_id=0
    // means the filesystem tree of the open descriptor.
    let mut args: Args = unsafe { std::mem::zeroed() };
    args.key.tree_id = tree;
    args.key.min_objectid = object;
    args.key.max_objectid = object;
    args.key.min_type = kind;
    args.key.max_type = kind;
    args.key.min_offset = start;
    args.key.max_offset = u64::MAX;
    args.key.max_transid = u64::MAX;
    args.key.nr_items = 128;
    // SAFETY: The file stays pinned and the kernel can write only this
    // complete, exclusively borrowed fixed-size argument for this ioctl.
    let rc = unsafe {
        libc::ioctl(
            file.as_raw_fd(),
            linux_raw_sys::ioctl::BTRFS_IOC_TREE_SEARCH as _,
            &mut args,
        )
    };
    if rc != 0 {
        return Err(unavailable(std::io::Error::last_os_error()));
    }
    Ok(args)
}

/// Every file and folder of the subvolume whose inode was written since the
/// transaction `since`. Unchanged parts of the tree are not read.
#[allow(
    unsafe_code,
    reason = "Linux Btrfs tree search uses a fixed-size in/out buffer"
)]
pub(in super::super) fn changed(
    dir: &File,
    since: u64,
    mut visit: impl FnMut(Inode) -> Result<()>,
) -> Result<()> {
    let mut object = 256u64;
    loop {
        // SAFETY: As in `search`: integers and a fixed char array, for which
        // zero is valid, written only by this ioctl.
        let mut args: Args = unsafe { std::mem::zeroed() };
        args.key.min_objectid = object;
        args.key.max_objectid = LAST;
        args.key.min_type = INODE;
        args.key.max_type = INODE;
        args.key.max_offset = u64::MAX;
        args.key.min_transid = since;
        args.key.max_transid = u64::MAX;
        args.key.nr_items = 128;
        // SAFETY: The directory stays open and the kernel writes only this
        // exclusively borrowed argument.
        let rc = unsafe {
            libc::ioctl(
                dir.as_raw_fd(),
                linux_raw_sys::ioctl::BTRFS_IOC_TREE_SEARCH as _,
                &mut args,
            )
        };
        if rc != 0 {
            return Err(unavailable(std::io::Error::last_os_error()));
        }
        if args.key.nr_items == 0 {
            return Ok(());
        }
        let page = args.buf.map(|c| c as u8);
        let mut buf = &page[..];
        for _ in 0..args.key.nr_items {
            object = u64::from_ne_bytes(take(buf, offset_of!(Header, objectid))?);
            let kind = u32::from_ne_bytes(take(buf, offset_of!(Header, type_))?);
            let len = u32::from_ne_bytes(take(buf, offset_of!(Header, len))?) as usize;
            let item = buf
                .get(size_of::<Header>()..size_of::<Header>() + len)
                .ok_or_else(|| invalid("truncated inode record"))?;
            buf = &buf[size_of::<Header>() + len..];
            if kind != INODE {
                continue;
            }
            if u64::from_le_bytes(take(item, offset_of!(Item, transid))?) >= since {
                visit(Inode {
                    number: object,
                    generation: u64::from_le_bytes(take(item, offset_of!(Item, generation))?),
                    mode: u32::from_le_bytes(take(item, offset_of!(Item, mode))?),
                })?;
            }
        }
        if object >= LAST {
            return Ok(());
        }
        object += 1;
    }
}

pub(in super::super) struct Inode {
    number: u64,
    generation: u64,
    mode: u32,
}

impl Inode {
    /// Without a path, which could lead elsewhere by now. None if it is
    /// neither a file nor a folder, or was deleted meanwhile.
    #[allow(unsafe_code, reason = "Opening by handle takes a fixed-size argument")]
    pub(in super::super) fn open(&self, dir: &File, subvolume: u64) -> Result<Option<File>> {
        #[repr(C)]
        struct Handle {
            bytes: libc::c_uint,
            kind: libc::c_int,
            inode: [u8; 8],
            subvolume: [u8; 8],
            generation: [u8; 4],
        }
        if !matches!(self.mode & libc::S_IFMT, libc::S_IFREG | libc::S_IFDIR) {
            return Ok(None);
        }
        let mut handle = Handle {
            bytes: 20,
            kind: 0x4d,
            inode: self.number.to_ne_bytes(),
            subvolume: subvolume.to_ne_bytes(),
            // The kernel compares the lower half only.
            generation: (self.generation as u32).to_ne_bytes(),
        };
        // SAFETY: The handle has the layout of `struct file_handle` with the 20
        // bytes it announces, and both arguments outlive the call.
        let fd = unsafe {
            libc::open_by_handle_at(
                dir.as_raw_fd(),
                std::ptr::from_mut(&mut handle).cast(),
                libc::O_RDONLY | libc::O_NOFOLLOW | libc::O_NONBLOCK | libc::O_CLOEXEC,
            )
        };
        if fd < 0 {
            let e = std::io::Error::last_os_error();
            return match e.raw_os_error() {
                Some(libc::ESTALE | libc::ENOENT) => Ok(None),
                _ => Err(unavailable(e)),
            };
        }
        // SAFETY: The call succeeded, so this is a new descriptor nobody else owns.
        Ok(Some(unsafe { std::os::fd::FromRawFd::from_raw_fd(fd) }))
    }
}

const INODE: u32 = linux_raw_sys::btrfs::BTRFS_INODE_ITEM_KEY;
/// `BTRFS_LAST_FREE_OBJECTID`.
const LAST: u64 = 256u64.wrapping_neg();

pub(in super::super) fn take<const N: usize>(data: &[u8], at: usize) -> Result<[u8; N]> {
    data.get(at..at + N)
        .and_then(|v| v.try_into().ok())
        .ok_or_else(|| invalid("truncated extent record"))
}

fn count_page(mut buf: &[u8], n: u32, ino: u64, start: u64) -> Result<(u64, u64)> {
    let mut next = start;
    let mut charge = 0u64;
    for _ in 0..n {
        let object = u64::from_ne_bytes(take(buf, offset_of!(Header, objectid))?);
        let kind = u32::from_ne_bytes(take(buf, offset_of!(Header, type_))?);
        let offset = u64::from_ne_bytes(take(buf, offset_of!(Header, offset))?);
        let len = u32::from_ne_bytes(take(buf, offset_of!(Header, len))?) as usize;
        require(
            object == ino
                && kind == DATA
                && offset >= next
                && len > offset_of!(Extent, type_)
                && len <= buf.len().saturating_sub(size_of::<Header>()),
            "ambiguous extent page",
        )?;
        next = offset
            .checked_add(1)
            .ok_or_else(|| invalid("extent offset overflow"))?;
        let (item, rest) = buf[size_of::<Header>()..].split_at(len);
        buf = rest;
        let disk = match item[offset_of!(Extent, type_)] {
            0 => 0, // Inline data is covered by the item itself.
            1 | 2 if len == size_of::<Extent>() => {
                u64::from_le_bytes(take(item, offset_of!(Extent, disk_num_bytes))?)
            }
            _ => return Err(invalid("unknown extent encoding")),
        };
        // Include a metadata path for the item and for every 256 KiB
        // checksum range of the entire physical extent, even if shared.
        charge = charge
            .checked_add(1 + disk.div_ceil(256 << 10))
            .ok_or_else(|| invalid("extent charge overflow"))?;
    }
    Ok((next, charge))
}

pub(crate) fn paths(file: &File, ino: u64) -> Result<u64> {
    let (mut offset, mut total) = (0, 0u64);
    for _ in 0..PAGES {
        let result = search(file, 0, ino, DATA, offset)?;
        if result.key.nr_items == 0 {
            return Ok(total);
        }
        let (next, cost) = count_page(
            &result.buf.map(|c| c as u8),
            result.key.nr_items,
            ino,
            offset,
        )?;
        total = total
            .checked_add(cost)
            .ok_or_else(|| invalid("extent inventory overflow"))?;
        offset = next;
    }
    Err(invalid("extent inventory limit reached"))
}

/// The chunk tree of a mounted filesystem, in the form `btrfs inspect-internal
/// dump-tree` prints. The kernel holds it in memory, while the command reads
/// it from disks that may be busy.
pub(crate) fn chunks(root: &File) -> Result<String> {
    let (mut offset, mut out) = (0, String::new());
    for _ in 0..PAGES {
        let found = search(root, CHUNK_TREE.into(), CHUNKS.into(), CHUNK, offset)?;
        if found.key.nr_items == 0 {
            return Ok(out);
        }
        offset = chunk_page(
            &found.buf.map(|c| c as u8),
            found.key.nr_items,
            offset,
            &mut out,
        )?;
    }
    Err(invalid("chunk inventory limit reached"))
}

fn chunk_page(mut buf: &[u8], n: u32, start: u64, out: &mut String) -> Result<u64> {
    use std::fmt::Write;
    let mut next = start;
    for _ in 0..n {
        let kind = u32::from_ne_bytes(take(buf, offset_of!(Header, type_))?);
        let offset = u64::from_ne_bytes(take(buf, offset_of!(Header, offset))?);
        let len = u32::from_ne_bytes(take(buf, offset_of!(Header, len))?) as usize;
        require(
            kind == CHUNK
                && offset >= next
                && len >= size_of::<Chunk>()
                && len <= buf.len().saturating_sub(size_of::<Header>()),
            "ambiguous chunk page",
        )?;
        next = offset
            .checked_add(1)
            .ok_or_else(|| invalid("chunk offset overflow"))?;
        let (item, rest) = buf[size_of::<Header>()..].split_at(len);
        buf = rest;
        let word = |at| take(item, at).map(u64::from_le_bytes);
        let stripes = u16::from_le_bytes(take(item, offset_of!(Chunk, num_stripes))?);
        let first = offset_of!(Chunk, stripe);
        require(
            len == first + usize::from(stripes) * size_of::<Stripe>(),
            "truncated chunk record",
        )?;
        let flags = word(offset_of!(Chunk, type_))?;
        let kind = match flags & 7 {
            1 => "DATA",
            2 => "SYSTEM",
            4 => "METADATA",
            _ => return Err(invalid("unknown chunk type")),
        };
        let profile = match flags >> 3 {
            0 => "single",
            1 => "RAID0",
            2 => "RAID1",
            4 => "DUP",
            8 => "RAID10",
            64 => "RAID1C3",
            _ => return Err(invalid("unknown chunk profile")),
        };
        let _ = write!(
            out,
            "key (FIRST_CHUNK_TREE CHUNK_ITEM {offset})\nlength {} owner 2 stripe_len {} type {kind}|{profile}\nnum_stripes {stripes} sub_stripes {}\n",
            word(offset_of!(Chunk, length))?,
            word(offset_of!(Chunk, stripe_len))?,
            u16::from_le_bytes(take(item, offset_of!(Chunk, sub_stripes))?),
        );
        for i in 0..usize::from(stripes) {
            let at = first + i * size_of::<Stripe>();
            let _ = writeln!(
                out,
                "stripe {i} devid {} offset {}",
                word(at + offset_of!(Stripe, devid))?,
                word(at + offset_of!(Stripe, offset))?,
            );
        }
    }
    Ok(next)
}

#[test]
fn chunk_records_read_like_the_printed_tree() {
    let words = |v: &[u64]| v.iter().flat_map(|n| n.to_le_bytes()).collect::<Vec<_>>();
    let mut page = Vec::new();
    for (i, kind) in [1u64, 2, 4].into_iter().enumerate() {
        let at = (i as u64 + 1) << 20;
        let mut item = words(&[1 << 20, 2, 65536, kind | 16]);
        item.extend([0; 12]);
        item.extend([2, 0, 1, 0]);
        for devid in [1u64, 2] {
            item.extend(words(&[devid, at, 0, 0]));
        }
        page.extend(words(&[9, 256, at]));
        page.extend(CHUNK.to_ne_bytes());
        page.extend((item.len() as u32).to_ne_bytes());
        page.extend(item);
    }
    let mut text = String::new();
    assert_eq!(chunk_page(&page, 3, 0, &mut text).unwrap(), (3 << 20) + 1);
    let chunks = super::super::health::parse(&text).unwrap();
    assert_eq!(chunks.len(), 3);
    assert_eq!(chunks[0].stripes, [(1, 1 << 20), (2, 1 << 20)]);
    page.pop();
    assert!(chunk_page(&page, 3, 0, &mut String::new()).is_err());
}

#[test]
fn sparse_offsets_do_not_hide_physical_extent_cost_or_allow_repeated_items() {
    let mut header = vec![0u8; size_of::<Header>()];
    header[8..16].copy_from_slice(&258u64.to_ne_bytes());
    header[16..24].copy_from_slice(&(1u64 << 40).to_ne_bytes());
    header[24..28].copy_from_slice(&DATA.to_ne_bytes());
    header[28..32].copy_from_slice(&(size_of::<Extent>() as u32).to_ne_bytes());
    let mut item = vec![0u8; size_of::<Extent>()];
    item[offset_of!(Extent, type_)] = 1;
    let at = offset_of!(Extent, disk_num_bytes);
    item[at..at + 8].copy_from_slice(&(1u64 << 20).to_le_bytes());
    header.extend(item);
    assert_eq!(count_page(&header, 1, 258, 0).unwrap(), ((1 << 40) + 1, 5));
    assert!(count_page(&header, 1, 259, 0).is_err());
    assert!(count_page(&header.repeat(2), 2, 258, 0).is_err());
    header.pop();
    assert!(count_page(&header, 1, 258, 0).is_err());
}

#[test]
fn preserve_mirror_order_and_sub_stripes_in_mounted_chunk_trees() {
    let words = |v: &[u64]| v.iter().flat_map(|n| n.to_le_bytes()).collect::<Vec<_>>();
    let mut item = words(&[2 << 30, 2, 65536, 1 | 64]);
    item.extend([0; 12]);
    item.extend([4, 0, 2, 0]);
    for id in [4, 1, 3, 2] {
        item.extend(words(&[id, 1 << 20, 0, 0]));
    }
    let mut page = words(&[9, 256, 1 << 20]);
    page.extend(CHUNK.to_ne_bytes());
    page.extend((item.len() as u32).to_ne_bytes());
    page.extend(item);
    let mut text = String::new();
    chunk_page(&page, 1, 0, &mut text).unwrap();
    assert!(text.contains("type DATA|RAID10\nnum_stripes 4 sub_stripes 2\n"));
    assert_eq!(
        text.lines()
            .skip(3)
            .map(|s| s.split_whitespace().nth(3).unwrap())
            .collect::<Vec<_>>(),
        ["4", "1", "3", "2"]
    );
    assert!(super::super::health::listed(&text).is_err());
}
