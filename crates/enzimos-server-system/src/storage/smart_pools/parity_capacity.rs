//! Size one fixed parity set. The caller has already subtracted recovery
//! reserves and all existing allocations. Never round into those reserves.
pub const MAX_PARITY_MEMBER_BYTES: u64 = 16 << 40;

pub fn equal_member_bytes(available: impl Iterator<Item = u64>) -> u64 {
    let smallest = available.min().unwrap_or(0);
    (smallest.min(MAX_PARITY_MEMBER_BYTES) >> 30) << 30
}
