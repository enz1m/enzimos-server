//! Size one fixed parity set. The caller has already subtracted recovery
//! reserves and all existing allocations. Never round into those reserves.
pub const MAX_PARITY_MEMBER_BYTES: u64 = 16 << 40;

pub fn equal_member_bytes(available: impl Iterator<Item = u64>) -> u64 {
    let smallest = available.min().unwrap_or(0);
    (smallest.min(MAX_PARITY_MEMBER_BYTES) >> 30) << 30
}

#[test]
fn automatic_size_rounds_down_and_never_uses_an_unpaired_tail() {
    let tb = 1_000_000_000_000u64;
    let common = equal_member_bytes([4, 4, 4, 4, 12].into_iter().map(|n| n * tb));
    assert_eq!(common, 3725 << 30);
    assert_eq!(equal_member_bytes([20 << 40; 3].into_iter()), 16 << 40);
    assert_eq!(equal_member_bytes([1 << 40, 0, 1 << 40].into_iter()), 0);
}
