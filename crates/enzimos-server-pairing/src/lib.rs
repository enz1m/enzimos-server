//! The pairing handshake between an enzimOS Server and a desktop.
//!
//! The person signs in to the server from the desktop, the server shows a
//! six-digit code, and the person types it on the desktop. Both sides then run
//! CPace keyed by the code. The handshake is bound to the pairing and to the
//! fingerprint of the certificate authority the desktop saw over TLS, so a
//! machine in the middle with its own certificate cannot complete it without
//! the code, and one guess is all it gets: the server accepts one exchange per
//! code.
//!
//! Each side proves it derived the same keys: the server first, so a desktop
//! never sends its certificate request to a server that did not know the code,
//! then the desktop, over the request it wants signed.

use hmac::{Hmac, Mac};
use pake_cpace::{CPace, STEP1_PACKET_BYTES, STEP2_PACKET_BYTES, Step1Out};
use sha2::{Digest, Sha256};

/// Digits in a pairing code.
pub const CODE_DIGITS: usize = 6;
/// Length of a confirmation tag.
pub const TAG_BYTES: usize = 32;

const SERVER_LABEL: &[u8] = b"enzimos-server pairing: server confirms";
const DEVICE_LABEL: &[u8] = b"enzimos-server pairing: device confirms";

type HmacSha256 = Hmac<Sha256>;

/// Why a handshake step failed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Error {
    /// The code is not six digits.
    BadCode,
    /// A message has the wrong length or is not a valid group element.
    Malformed,
    /// The other side did not derive the same keys: a wrong code or a
    /// different server.
    Mismatch,
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Error::BadCode => "the code must be six digits",
            Error::Malformed => "malformed pairing message",
            Error::Mismatch => "the codes did not match",
        })
    }
}

impl std::error::Error for Error {}

/// The code's digits without spaces or separators.
pub fn normalize_code(code: &str) -> Result<String, Error> {
    let digits: String = code
        .chars()
        .filter(|c| !c.is_whitespace() && *c != '-')
        .collect();
    if digits.len() == CODE_DIGITS && digits.bytes().all(|b| b.is_ascii_digit()) {
        Ok(digits)
    } else {
        Err(Error::BadCode)
    }
}

/// A new code, shown as `123 456`.
pub fn format_code(code: &str) -> String {
    format!("{} {}", &code[..3], &code[3..])
}

fn identities(ca_fingerprint: &str) -> (String, String) {
    (
        "enzimos-server device".to_owned(),
        format!("enzimos-server {}", ca_fingerprint.to_ascii_lowercase()),
    )
}

fn tag(key: &[u8], label: &[u8], parts: &[&[u8]]) -> [u8; TAG_BYTES] {
    let mut mac = HmacSha256::new_from_slice(key).expect("HMAC takes any key length");
    mac.update(label);
    for part in parts {
        mac.update(&(part.len() as u64).to_be_bytes());
        mac.update(part);
    }
    mac.finalize().into_bytes().into()
}

fn verify(key: &[u8], label: &[u8], parts: &[&[u8]], expected: &[u8]) -> bool {
    let mut mac = HmacSha256::new_from_slice(key).expect("HMAC takes any key length");
    mac.update(label);
    for part in parts {
        mac.update(&(part.len() as u64).to_be_bytes());
        mac.update(part);
    }
    mac.verify_slice(expected).is_ok()
}

/// The desktop's side before the server answers.
pub struct DeviceStart {
    step: Step1Out,
    packet: [u8; STEP1_PACKET_BYTES],
}

impl DeviceStart {
    /// Starts a handshake for `pairing_id` with the server whose CA has
    /// `ca_fingerprint`, keyed by the code the person typed.
    pub fn new(code: &str, pairing_id: &str, ca_fingerprint: &str) -> Result<Self, Error> {
        let code = normalize_code(code)?;
        let (a, b) = identities(ca_fingerprint);
        let step = CPace::step1(&code, &a, &b, Some(pairing_id.as_bytes()))
            .map_err(|_| Error::Malformed)?;
        let packet = step.packet();
        Ok(Self { step, packet })
    }

    /// The first message, for the server.
    pub fn message(&self) -> &[u8] {
        &self.packet
    }

    /// Checks the server's answer and its confirmation tag.
    pub fn finish(self, answer: &[u8], server_tag: &[u8]) -> Result<DeviceKeys, Error> {
        let answer: [u8; STEP2_PACKET_BYTES] = answer.try_into().map_err(|_| Error::Malformed)?;
        let keys = self.step.step3(&answer).map_err(|_| Error::Malformed)?;
        if !verify(&keys.k2, SERVER_LABEL, &[&self.packet, &answer], server_tag) {
            return Err(Error::Mismatch);
        }
        Ok(DeviceKeys {
            k1: keys.k1,
            transcript: [self.packet.to_vec(), answer.to_vec()].concat(),
        })
    }
}

impl DeviceStart {
    /// Derives the keys without checking the server's tag. A desktop never
    /// does this; it exists to test that the server refuses a request tagged
    /// with keys from a different code.
    pub fn keys_without_checking(self, answer: &[u8]) -> Result<DeviceKeys, Error> {
        let answer: [u8; STEP2_PACKET_BYTES] = answer.try_into().map_err(|_| Error::Malformed)?;
        let keys = self.step.step3(&answer).map_err(|_| Error::Malformed)?;
        Ok(DeviceKeys {
            k1: keys.k1,
            transcript: [self.packet.to_vec(), answer.to_vec()].concat(),
        })
    }
}

/// The desktop's keys once the server proved it knew the code.
pub struct DeviceKeys {
    k1: [u8; 32],
    transcript: Vec<u8>,
}

impl DeviceKeys {
    /// Tags the certificate request the desktop sends to be signed.
    pub fn confirm(&self, request: &[u8]) -> [u8; TAG_BYTES] {
        tag(
            &self.k1,
            DEVICE_LABEL,
            &[&self.transcript, &Sha256::digest(request)],
        )
    }
}

/// The server's side after answering.
pub struct ServerKeys {
    k1: [u8; 32],
    transcript: Vec<u8>,
}

/// The server's answer to a desktop's first message.
pub struct ServerAnswer {
    pub keys: ServerKeys,
    pub message: Vec<u8>,
    pub tag: [u8; TAG_BYTES],
}

/// Answers the desktop's first message with the code the server showed.
pub fn server_answer(
    code: &str,
    pairing_id: &str,
    ca_fingerprint: &str,
    message: &[u8],
) -> Result<ServerAnswer, Error> {
    let code = normalize_code(code)?;
    let first: [u8; STEP1_PACKET_BYTES] = message.try_into().map_err(|_| Error::Malformed)?;
    let (a, b) = identities(ca_fingerprint);
    let step = CPace::step2(&first, &code, &a, &b, Some(pairing_id.as_bytes()))
        .map_err(|_| Error::Malformed)?;
    let keys = step.shared_keys();
    let answer = step.packet();
    Ok(ServerAnswer {
        tag: tag(&keys.k2, SERVER_LABEL, &[&first, &answer]),
        keys: ServerKeys {
            k1: keys.k1,
            transcript: [first.to_vec(), answer.to_vec()].concat(),
        },
        message: answer.to_vec(),
    })
}

impl ServerKeys {
    /// True when the desktop derived the same keys and tagged this request.
    pub fn verify_device(&self, request: &[u8], device_tag: &[u8]) -> bool {
        verify(
            &self.k1,
            DEVICE_LABEL,
            &[&self.transcript, &Sha256::digest(request)],
            device_tag,
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const FP: &str = "ab12";

    fn run(device_code: &str, server_code: &str, device_fp: &str) -> Result<bool, Error> {
        let start = DeviceStart::new(device_code, "p1", device_fp)?;
        let answer = server_answer(server_code, "p1", FP, start.message())?;
        let keys = start.finish(&answer.message, &answer.tag)?;
        let tag = keys.confirm(b"request");
        Ok(answer.keys.verify_device(b"request", &tag))
    }

    #[test]
    fn same_code_pairs() {
        assert_eq!(run("482913", "482 913", FP), Ok(true));
    }

    #[test]
    fn wrong_code_fails_on_the_desktop() {
        assert_eq!(run("482914", "482913", FP), Err(Error::Mismatch));
    }

    #[test]
    fn other_certificate_authority_fails() {
        assert_eq!(run("482913", "482913", "cd34"), Err(Error::Mismatch));
    }

    #[test]
    fn wrong_code_fails_on_the_server() {
        // A desktop that ignores the server's tag still cannot get its
        // request accepted.
        let start = DeviceStart::new("111111", "p1", FP).unwrap();
        let answer = server_answer("222222", "p1", FP, start.message()).unwrap();
        let keys = start.keys_without_checking(&answer.message).unwrap();
        assert!(!answer.keys.verify_device(b"r", &keys.confirm(b"r")));
    }

    #[test]
    fn tag_covers_the_request() {
        let start = DeviceStart::new("123456", "p1", FP).unwrap();
        let answer = server_answer("123456", "p1", FP, start.message()).unwrap();
        let keys = start.finish(&answer.message, &answer.tag).unwrap();
        let tag = keys.confirm(b"request");
        assert!(!answer.keys.verify_device(b"other request", &tag));
    }

    #[test]
    fn codes() {
        assert_eq!(normalize_code(" 123-456 "), Ok("123456".into()));
        assert_eq!(normalize_code("12345"), Err(Error::BadCode));
        assert_eq!(normalize_code("12345a"), Err(Error::BadCode));
        assert_eq!(format_code("123456"), "123 456");
    }
}
