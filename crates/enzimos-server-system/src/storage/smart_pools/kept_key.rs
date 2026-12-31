//! Keeps the key of an open pool in root's kernel keyring, so that a disk that
//! was away for a moment opens again without anyone. Kernel keys are never
//! swapped, outlive this service, and are gone after a restart of the computer.
use super::{Result, require, unavailable};
use crate::{LockedPageAlloc, storage::encryption::LockedKey32};
use std::ffi::CString;

const LEN: usize = 40;
/// Only for processes of the user that keeps it.
const PERMISSIONS: libc::c_long = 0x3f3f_0000;

fn name(pool: &str) -> Result<CString> {
    CString::new(format!("enzimos-smart:{pool}")).map_err(unavailable)
}

fn checked(found: libc::c_long) -> Result<libc::c_long> {
    if found < 0 {
        return Err(unavailable(std::io::Error::last_os_error()));
    }
    Ok(found)
}

fn keyctl(op: u32, id: libc::c_long) -> Result<libc::c_long> {
    let arg = match op {
        libc::KEYCTL_SETPERM => PERMISSIONS,
        libc::KEYCTL_LINK => libc::KEY_SPEC_THREAD_KEYRING.into(),
        _ => 0,
    };
    #[allow(unsafe_code, reason = "these operations take integers")]
    // SAFETY: no operation used here takes a pointer.
    checked(unsafe { libc::syscall(libc::SYS_keyctl, libc::c_long::from(op), id, arg) })
}

fn find(pool: &str) -> Result<Option<libc::c_long>> {
    let name = name(pool)?;
    #[allow(unsafe_code, reason = "the kernel only reads two C strings")]
    // SAFETY: both strings end in NUL and live until the call returns.
    let found = unsafe {
        libc::syscall(
            libc::SYS_keyctl,
            libc::c_long::from(libc::KEYCTL_SEARCH),
            libc::c_long::from(libc::KEY_SPEC_USER_KEYRING),
            c"user".as_ptr(),
            name.as_ptr(),
            0 as libc::c_long,
        )
    };
    if found < 0 {
        let e = std::io::Error::last_os_error();
        return match e.raw_os_error() {
            Some(libc::ENOKEY | libc::EKEYEXPIRED | libc::EKEYREVOKED) => Ok(None),
            _ => Err(unavailable(e)),
        };
    }
    Ok(Some(found))
}

/// A service has a session of its own. Without this link it may add a key, but
/// not change who can read it, or remove it before that was changed.
fn own() -> Result<()> {
    keyctl(libc::KEYCTL_LINK, libc::KEY_SPEC_USER_KEYRING.into()).map(drop)
}

/// Replaces what was kept for this pool before. After a failure the key can
/// still be there.
pub(super) fn keep(pool: &str, generation: u64, key: &LockedKey32) -> Result<()> {
    let name = name(pool)?;
    let mut secret = LockedPageAlloc::new(LEN).map_err(unavailable)?;
    secret.as_mut_slice()[..8].copy_from_slice(&generation.to_le_bytes());
    secret.as_mut_slice()[8..].copy_from_slice(key.as_slice());
    own()?;
    #[allow(unsafe_code, reason = "the kernel copies the strings and the secret")]
    // SAFETY: the strings end in NUL, and `secret` is readable for `LEN` bytes.
    let id = checked(unsafe {
        libc::syscall(
            libc::SYS_add_key,
            c"user".as_ptr(),
            name.as_ptr(),
            secret.as_slice().as_ptr(),
            LEN,
            libc::c_long::from(libc::KEY_SPEC_USER_KEYRING),
        )
    })?;
    keyctl(libc::KEYCTL_SETPERM, id).map(drop)
}

fn read(pool: &str) -> Result<Option<LockedPageAlloc>> {
    let Some(id) = find(pool)? else {
        return Ok(None);
    };
    let mut secret = LockedPageAlloc::new(LEN).map_err(unavailable)?;
    #[allow(unsafe_code, reason = "the kernel writes into a buffer of known size")]
    // SAFETY: `secret` is writable for the `LEN` bytes the kernel is told.
    let read = checked(unsafe {
        libc::syscall(
            libc::SYS_keyctl,
            libc::c_long::from(libc::KEYCTL_READ),
            id,
            secret.as_mut_slice().as_mut_ptr(),
            LEN,
        )
    })?;
    require(usize::try_from(read) == Ok(LEN), "unexpected kept key")?;
    Ok(Some(secret))
}

pub(super) fn kept(pool: &str, generation: u64) -> Result<Option<LockedKey32>> {
    let secret = read(pool)?.filter(|s| s.as_slice()[..8] == generation.to_le_bytes());
    secret
        .map(|s| LockedKey32::from_slice(&s.as_slice()[8..]))
        .transpose()
}

/// Which key of the pool is kept.
pub(super) fn generation(pool: &str) -> Result<Option<u64>> {
    let first = |s: LockedPageAlloc| s.as_slice()[..8].try_into().map(u64::from_le_bytes);
    read(pool)?.map(first).transpose().map_err(unavailable)
}

pub(super) fn forget(pool: &str) -> Result<()> {
    if let Some(id) = find(pool)? {
        own()?;
        keyctl(libc::KEYCTL_INVALIDATE, id)?;
    }
    Ok(())
}
