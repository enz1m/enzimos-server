//! Random tokens from the operating system's generator.

use data_encoding::BASE64URL_NOPAD;

/// `N` random bytes. The OS generator failing is not recoverable.
pub fn bytes<const N: usize>() -> [u8; N] {
    let mut buf = [0u8; N];
    getrandom::fill(&mut buf).expect("the operating system's random generator failed");
    buf
}

/// A 256-bit URL-safe token.
pub fn token() -> String {
    BASE64URL_NOPAD.encode(&bytes::<32>())
}
