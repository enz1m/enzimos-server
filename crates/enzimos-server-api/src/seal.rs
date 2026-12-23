//! Seals secrets the server must give back later, such as share passwords for
//! paired devices, with a key kept in a private file next to the database.

use std::path::Path;

use chacha20poly1305::aead::{Aead, KeyInit, Payload};
use chacha20poly1305::{XChaCha20Poly1305, XNonce};

use crate::error::{Error, Result};
use crate::random;

const NONCE_BYTES: usize = 24;

pub struct Sealer {
    cipher: XChaCha20Poly1305,
}

impl Sealer {
    /// Reads the key at `path`, creating it on first use.
    pub fn open(path: &Path) -> Result<Self> {
        let key = match std::fs::read(path) {
            Ok(key) if key.len() == 32 => key,
            Ok(_) => return Err(Error::internal(format_args!("{}: bad key", path.display()))),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                let key = random::bytes::<32>().to_vec();
                write_new(path, &key)?;
                key
            }
            Err(e) => return Err(Error::internal(format_args!("{}: {e}", path.display()))),
        };
        Ok(Self {
            cipher: XChaCha20Poly1305::new_from_slice(&key).map_err(Error::internal)?,
        })
    }

    pub fn for_tests() -> Self {
        Self {
            cipher: XChaCha20Poly1305::new_from_slice(&random::bytes::<32>()).expect("32-byte key"),
        }
    }

    pub fn seal(&self, plain: &[u8]) -> Vec<u8> {
        self.seal_for("", plain)
    }

    pub fn open_sealed(&self, sealed: &[u8]) -> Option<Vec<u8>> {
        self.open_for("", sealed)
    }

    /// Seals something that leaves the server and comes back. It opens only
    /// for the same `purpose`.
    pub fn seal_for(&self, purpose: &str, plain: &[u8]) -> Vec<u8> {
        let aad = purpose.as_bytes();
        let nonce = random::bytes::<NONCE_BYTES>();
        let mut out = nonce.to_vec();
        out.extend(
            self.cipher
                .encrypt(XNonce::from_slice(&nonce), Payload { msg: plain, aad })
                .expect("XChaCha20-Poly1305 encryption cannot fail"),
        );
        out
    }

    pub fn open_for(&self, purpose: &str, sealed: &[u8]) -> Option<Vec<u8>> {
        let aad = purpose.as_bytes();
        if sealed.len() < NONCE_BYTES {
            return None;
        }
        let (nonce, msg) = sealed.split_at(NONCE_BYTES);
        self.cipher
            .decrypt(XNonce::from_slice(nonce), Payload { msg, aad })
            .ok()
    }
}

fn write_new(path: &Path, key: &[u8]) -> Result<()> {
    use std::io::Write;
    use std::os::unix::fs::OpenOptionsExt;
    let mut file = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(path)
        .map_err(|e| Error::internal(format_args!("{}: {e}", path.display())))?;
    file.write_all(key)
        .and_then(|()| file.sync_all())
        .map_err(|e| Error::internal(format_args!("{}: {e}", path.display())))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trip_and_tamper() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("key");
        let sealed = Sealer::open(&path).unwrap().seal(b"secret");
        let again = Sealer::open(&path).unwrap();
        assert_eq!(again.open_sealed(&sealed).unwrap(), b"secret");
        let mut bad = sealed.clone();
        *bad.last_mut().unwrap() ^= 1;
        assert!(again.open_sealed(&bad).is_none());
        assert!(Sealer::for_tests().open_sealed(&sealed).is_none());
    }
}
