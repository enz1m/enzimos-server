//! Count allocated file extent items from the pinned subvolume. FIEMAP
//! can coalesce adjacent extents and st_size includes sparse holes.
use super::super::{Result, invalid, require, unavailable};
use linux_raw_sys::btrfs::{
    BTRFS_EXTENT_DATA_KEY as DATA, btrfs_file_extent_item as Extent,
    btrfs_ioctl_search_args as Args, btrfs_ioctl_search_header as Header,
};
use std::fs::File;
use std::mem::{offset_of, size_of};
use std::os::fd::AsRawFd;

#[allow(
    unsafe_code,
    reason = "Linux Btrfs tree search uses a fixed-size in/out buffer"
)]
fn page(file: &File, ino: u64, start: u64) -> Result<Args> {
    // SAFETY: Args is the kernel UAPI structure containing integers and a
    // fixed char array. Zero initializes all reserved fields. tree_id=0
    // restricts this lookup to the filesystem tree of the open descriptor.
    let mut args: Args = unsafe { std::mem::zeroed() };
    args.key.min_objectid = ino;
    args.key.max_objectid = ino;
    args.key.min_type = DATA;
    args.key.max_type = DATA;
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

fn take<const N: usize>(data: &[u8], at: usize) -> Result<[u8; N]> {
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
    for _ in 0..4096 {
        let result = page(file, ino, offset)?;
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
