//! RFC 6238 time-based one-time passwords: SHA-1, six digits, 30-second
//! steps, accepting the previous and next step for clock skew.

use data_encoding::BASE32_NOPAD;
use hmac::{Hmac, Mac};
use sha1::Sha1;

pub const STEP_SECONDS: i64 = 30;
pub const SECRET_BYTES: usize = 20;

pub fn encode_secret(secret: &[u8]) -> String {
    BASE32_NOPAD.encode(secret)
}

/// The `otpauth://` URI an authenticator app imports.
pub fn uri(issuer: &str, account: &str, secret: &[u8]) -> String {
    let label = format!("{}:{}", percent(issuer), percent(account));
    format!(
        "otpauth://totp/{label}?secret={}&issuer={}&algorithm=SHA1&digits=6&period={STEP_SECONDS}",
        encode_secret(secret),
        percent(issuer)
    )
}

fn percent(s: &str) -> String {
    let mut out = String::new();
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || b"-._~".contains(&b) {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

/// The code for one time step.
pub fn code_at(secret: &[u8], step: i64) -> u32 {
    let mut mac = Hmac::<Sha1>::new_from_slice(secret).expect("HMAC accepts any key length");
    mac.update(&(step as u64).to_be_bytes());
    let digest = mac.finalize().into_bytes();
    let offset = (digest[19] & 0x0f) as usize;
    let value = u32::from_be_bytes([
        digest[offset] & 0x7f,
        digest[offset + 1],
        digest[offset + 2],
        digest[offset + 3],
    ]);
    value % 1_000_000
}

/// The step `code` matches at time `now`, within one step either way.
pub fn matching_step(secret: &[u8], code: &str, now: i64) -> Option<i64> {
    let code = code.trim().replace(' ', "");
    if code.len() != 6 || !code.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let value: u32 = code.parse().ok()?;
    let current = now.div_euclid(STEP_SECONDS);
    [current - 1, current, current + 1]
        .into_iter()
        .find(|&step| subtle::ConstantTimeEq::ct_eq(&code_at(secret, step), &value).into())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// RFC 6238 appendix B, SHA-1 secret "12345678901234567890", last six digits.
    #[test]
    fn rfc6238_vectors() {
        let secret = b"12345678901234567890";
        for (time, expected) in [
            (59, 287_082),
            (1_111_111_109, 81_804),
            (1_234_567_890, 5_924),
            (2_000_000_000, 279_037),
        ] {
            assert_eq!(
                code_at(secret, time / STEP_SECONDS),
                expected,
                "time {time}"
            );
        }
    }

    #[test]
    fn skew_window() {
        let secret = b"12345678901234567890";
        let now = 1_111_111_109;
        let previous = format!("{:06}", code_at(secret, now / 30 - 1));
        let far = format!("{:06}", code_at(secret, now / 30 - 2));
        assert_eq!(matching_step(secret, &previous, now), Some(now / 30 - 1));
        assert_eq!(matching_step(secret, &far, now), None);
        assert_eq!(matching_step(secret, "12a456", now), None);
    }

    #[test]
    fn uri_escapes_label() {
        let u = uri("enzimOS Server", "anna", b"12345678901234567890");
        assert!(u.starts_with(
            "otpauth://totp/enzimOS%20Server:anna?secret=GEZDGNBVGY3TQOJQGEZDGNBVGY3TQOJQ&"
        ));
    }
}
