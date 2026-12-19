//! Encrypted data pool primitives:
//! - Portable, authenticated v1 ZFS recovery envelope (`argon2id-v19` RFC 9106 §4
//!   64 MiB profile + `ChaCha20-Poly1305` with canonical decimal AAD).
//! - 8×8 modhex recovery key generation & canonical normalization (matching
//!   `enzimos-server-installer`'s `systemd-cryptenroll --recovery-key` format).
//! - Session-bound volatile pre-commit secret store (`ZeroizeOnDrop`, 10-min TTL,
//!   immediate purge on session invalidation, never written to `operation.rs`).
//! - Fail-closed swap/core-dump guard (`MemorySwapMax=0`, `PR_SET_DUMPABLE=0`).
//! - Binary-safe 32-byte raw ZFS pipe runner (handles `0x00` and `0x0a`).

use std::collections::HashMap;
use std::io::{Read, Write};
use std::ops::Deref;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{Condvar, LazyLock, Mutex};
use std::time::{Duration, Instant};

use argon2::{Algorithm, Argon2, Params, Version};
use chacha20poly1305::aead::{AeadInPlace, KeyInit};
use chacha20poly1305::{ChaCha20Poly1305, Key, Nonce, Tag};
use data_encoding::BASE64URL_NOPAD;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use subtle::ConstantTimeEq;
use zeroize::Zeroize;

use crate::operation::Refusal;

/// ZFS user property storing the active portable recovery envelope on the
/// encryption root dataset.
pub const ZFS_ENVELOPE_PROP: &str = "dev.enzim.server:recovery-envelope-v1";
/// ZFS user property staging the next-generation envelope during two-phase
/// rotation before `zfs change-key` or recovery-key retirement.
pub const ZFS_PENDING_ENVELOPE_PROP: &str = "dev.enzim.server:recovery-envelope-pending-v1";
/// Root-only directory holding host-local pool key state (TPM2 blobs, local
/// passphrase slots, and local mirrors of on-pool recovery envelopes).
pub const POOL_KEYS_DIR: &str = "/var/lib/enzimos-server-system/pool-keys";
/// Server PCR 11 signing public key (same authority as the encrypted root disk).
pub const PCR_PUBLIC_KEY: &str = "/etc/enzimos-server/secure-boot/pcr-public.pem";

const ENVELOPE_MAX_ENCODED_LEN: usize = 1024;
const ENVELOPE_VERSION: u8 = 1;
const ARGON2_M_KIB: u32 = 65_536;
const ARGON2_T: u32 = 3;
const ARGON2_P: u32 = 4;
const ARGON2_OUT_LEN: usize = 32;
const MAX_CONCURRENT_KDF: usize = 2;
const PREP_TTL: Duration = Duration::from_secs(600);
const MAX_PENDING_PREPS: usize = 32;

/// Modhex alphabet used by `systemd-cryptenroll --recovery-key`.
const MODHEX: &[u8; 16] = b"cbdefghijklnrtuv";

static KDF_GATE: LazyLock<(Mutex<usize>, Condvar)> =
    LazyLock::new(|| (Mutex::new(0), Condvar::new()));

struct KdfPermit;

impl KdfPermit {
    fn acquire() -> Self {
        let (lock, cvar) = &*KDF_GATE;
        let mut active = lock.lock().unwrap_or_else(|e| e.into_inner());
        while *active >= MAX_CONCURRENT_KDF {
            active = cvar.wait(active).unwrap_or_else(|e| e.into_inner());
        }
        *active += 1;
        Self
    }
}

impl Drop for KdfPermit {
    fn drop(&mut self) {
        let (lock, cvar) = &*KDF_GATE;
        let mut active = lock.lock().unwrap_or_else(|e| e.into_inner());
        *active = active.saturating_sub(1);
        cvar.notify_one();
    }
}

/// Dedicated page-aligned secret byte buffer locked in physical RAM via
/// `mmap` + `mlock(2)` + `MADV_DONTDUMP`, zeroized and released (`munlock` +
/// `munmap`) on drop.
///
/// Each buffer owns its own whole page(s) so dropping a short-lived secret can
/// never unlock a co-located live secret on a shared heap page. Fails closed
/// with `Refusal("memory-lock-failed", ...)` if `mmap` or `mlock` fails.
pub struct LockedBytes(crate::LockedPageAlloc);

impl LockedBytes {
    pub fn zeroed(len: usize) -> Result<Self, Refusal> {
        crate::LockedPageAlloc::new(len).map(Self).map_err(|e| {
            tracing::error!(len, error = %e, "failed to lock secret buffer in RAM");
            Refusal(
                "memory-lock-failed",
                format!("cannot lock secret memory in RAM: {e}"),
            )
        })
    }

    pub fn from_slice(src: &[u8]) -> Result<Self, Refusal> {
        let mut out = Self::zeroed(src.len())?;
        out.0.as_mut_slice().copy_from_slice(src);
        Ok(out)
    }

    pub fn as_bytes(&self) -> &[u8] {
        self.0.as_slice()
    }

    pub fn as_mut_bytes(&mut self) -> &mut [u8] {
        self.0.as_mut_slice()
    }

    pub fn is_locked(&self) -> bool {
        true
    }
}

impl Deref for LockedBytes {
    type Target = [u8];
    fn deref(&self) -> &Self::Target {
        self.0.as_slice()
    }
}

/// Dedicated page-aligned 32-byte raw key locked in RAM (`mlock`/`munlock` + `Zeroize` on drop).
pub struct LockedKey32(LockedBytes);

impl LockedKey32 {
    pub fn zeroed() -> Result<Self, Refusal> {
        Ok(Self(LockedBytes::zeroed(32)?))
    }

    pub fn from_slice(src: &[u8]) -> Result<Self, Refusal> {
        if src.len() != 32 {
            return Err(Refusal("envelope-corrupt", "unexpected key length".into()));
        }
        Ok(Self(LockedBytes::from_slice(src)?))
    }

    pub fn as_array(&self) -> &[u8; 32] {
        self.0
            .as_bytes()
            .try_into()
            .expect("LockedKey32 always has 32 bytes")
    }

    pub fn as_mut_slice(&mut self) -> &mut [u8] {
        self.0.as_mut_bytes()
    }

    pub fn is_locked(&self) -> bool {
        self.0.is_locked()
    }
}

impl std::fmt::Debug for LockedKey32 {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("LockedKey32([redacted])")
    }
}

impl Deref for LockedKey32 {
    type Target = [u8; 32];
    fn deref(&self) -> &Self::Target {
        self.as_array()
    }
}

/// Dedicated page-aligned UTF-8 secret string locked in RAM (`mlock`/`munlock` + `Zeroize` on drop).
pub struct LockedString(LockedBytes);

impl LockedString {
    pub fn from_str_secret(s: &str) -> Result<Self, Refusal> {
        Ok(Self(LockedBytes::from_slice(s.as_bytes())?))
    }

    pub fn as_str(&self) -> &str {
        std::str::from_utf8(self.0.as_bytes()).expect("LockedString always holds valid UTF-8")
    }

    pub fn as_bytes(&self) -> &[u8] {
        self.0.as_bytes()
    }

    pub fn is_locked(&self) -> bool {
        self.0.is_locked()
    }
}

impl Deref for LockedString {
    type Target = str;
    fn deref(&self) -> &Self::Target {
        self.as_str()
    }
}

/// Generates a 256-bit recovery key formatted as eight 8-character modhex groups
/// (`xxxxxxxx-xxxxxxxx-...`), matching `systemd-cryptenroll --recovery-key`.
pub fn generate_recovery_key() -> Result<LockedString, Refusal> {
    let mut raw = LockedKey32::zeroed()?;
    getrandom::fill(raw.as_mut_slice())
        .map_err(|e| Refusal("internal", format!("entropy: {e}")))?;
    let mut buf = LockedBytes::zeroed(71)?;
    let dst = buf.as_mut_bytes();
    let mut pos = 0usize;
    for (i, byte) in raw.as_array().iter().enumerate() {
        if i > 0 && i % 4 == 0 {
            dst[pos] = b'-';
            pos += 1;
        }
        dst[pos] = MODHEX[(byte >> 4) as usize];
        dst[pos + 1] = MODHEX[(byte & 0x0f) as usize];
        pos += 2;
    }
    debug_assert_eq!(pos, 71);
    Ok(LockedString(buf))
}

/// Normalizes a modhex recovery key (trim, ASCII lowercase, strip `-`) and
/// validates that it contains exactly 64 modhex characters (256 bits).
pub fn normalize_recovery_key(input: &str) -> Result<LockedString, Refusal> {
    let mut buf = LockedBytes::zeroed(64)?;
    let dst = buf.as_mut_bytes();
    let mut pos = 0usize;
    for b in input.trim().bytes() {
        if b == b'-' {
            continue;
        }
        let lower = b.to_ascii_lowercase();
        if !MODHEX.contains(&lower) {
            return Err(Refusal(
                "invalid-recovery-key",
                "recovery key must be 8 groups of 8 modhex characters".into(),
            ));
        }
        if pos >= 64 {
            return Err(Refusal(
                "invalid-recovery-key",
                "recovery key must be 8 groups of 8 modhex characters".into(),
            ));
        }
        dst[pos] = lower;
        pos += 1;
    }
    if pos != 64 {
        return Err(Refusal(
            "invalid-recovery-key",
            "recovery key must be 8 groups of 8 modhex characters".into(),
        ));
    }
    Ok(LockedString(buf))
}

/// Normalizes a modhex recovery key when `input` has recovery-key syntax,
/// returning `Ok(None)` ONLY on `invalid-recovery-key` and propagating memory
/// lock or internal errors (`memory-lock-failed`) instead of masking them.
pub fn try_normalize_recovery_key(input: &str) -> Result<Option<LockedString>, Refusal> {
    match normalize_recovery_key(input) {
        Ok(norm) => Ok(Some(norm)),
        Err(r) if r.0 == "invalid-recovery-key" => Ok(None),
        Err(r) => Err(r),
    }
}

/// Formats a normalized 64-char modhex key with `-` every 8 characters.
pub fn format_recovery_key(normalized: &str) -> Result<LockedString, Refusal> {
    let bytes = normalized.as_bytes();
    let out_len = bytes.len() + bytes.len().saturating_sub(1) / 8;
    let mut buf = LockedBytes::zeroed(out_len)?;
    let dst = buf.as_mut_bytes();
    let mut pos = 0usize;
    for (i, &b) in bytes.iter().enumerate() {
        if i > 0 && i % 8 == 0 {
            dst[pos] = b'-';
            pos += 1;
        }
        dst[pos] = b;
        pos += 1;
    }
    Ok(LockedString(buf))
}

/// Generates 32 cryptographically random bytes (raw ZFS user wrapping key)
/// locked in RAM via dedicated page-aligned `mmap` + `mlock(2)` while held.
pub fn generate_raw_key() -> Result<LockedKey32, Refusal> {
    let mut raw = LockedKey32::zeroed()?;
    getrandom::fill(raw.as_mut_slice())
        .map_err(|e| Refusal("internal", format!("entropy: {e}")))?;
    Ok(raw)
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct KdfParams {
    pub alg: String,
    pub m_kib: u32,
    pub t: u32,
    pub p: u32,
    pub out_len: u32,
    pub salt: String,
}

/// Portable, authenticated v1 ZFS recovery envelope.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RecoveryEnvelope {
    pub version: u8,
    pub source_pool_guid: String,
    pub encryption_root_guid: String,
    pub key_generation: u64,
    pub kdf: KdfParams,
    pub cipher: String,
    pub nonce: String,
    pub ciphertext: String,
}

fn valid_decimal_u64(s: &str) -> bool {
    !s.is_empty()
        && s.bytes().all(|b| b.is_ascii_digit())
        && (s == "0" || !s.starts_with('0'))
        && s.parse::<u64>().is_ok()
}

fn envelope_aad(pool_guid: &str, root_guid: &str, key_gen: u64, slot: &str) -> Vec<u8> {
    format!("enzimos-zfs-envelope-v1\0{pool_guid}\0{root_guid}\0{key_gen}\0{slot}").into_bytes()
}

fn derive_kek(secret_bytes: &[u8], salt: &[u8; 32]) -> Result<LockedKey32, Refusal> {
    let _permit = KdfPermit::acquire();
    let params = Params::new(ARGON2_M_KIB, ARGON2_T, ARGON2_P, Some(ARGON2_OUT_LEN))
        .map_err(|e| Refusal("internal", format!("argon2 params: {e}")))?;
    let argon2 = Argon2::new(Algorithm::Argon2id, Version::V0x13, params);
    let mut kek = LockedKey32::zeroed()?;
    argon2
        .hash_password_into(secret_bytes, salt, kek.as_mut_slice())
        .map_err(|e| Refusal("internal", format!("argon2 derive: {e}")))?;
    Ok(kek)
}

pub type ValidatedEnvelope = ([u8; 32], [u8; 12], Vec<u8>);

impl RecoveryEnvelope {
    /// Wraps a 32-byte raw ZFS user wrapping key under a normalized 8×8 modhex
    /// recovery key, binding `(source_pool_guid, encryption_root_guid, key_generation)`.
    pub fn wrap(
        raw_key: &[u8; 32],
        recovery_key: &str,
        source_pool_guid: &str,
        encryption_root_guid: &str,
        key_generation: u64,
    ) -> Result<Self, Refusal> {
        if !valid_decimal_u64(source_pool_guid)
            || !valid_decimal_u64(encryption_root_guid)
            || key_generation == 0
        {
            return Err(Refusal(
                "envelope-corrupt",
                "invalid pool/root GUID or key generation".into(),
            ));
        }
        let norm = normalize_recovery_key(recovery_key)?;
        let mut salt = [0u8; 32];
        let mut nonce_bytes = [0u8; 12];
        getrandom::fill(&mut salt).map_err(|e| Refusal("internal", format!("salt: {e}")))?;
        getrandom::fill(&mut nonce_bytes)
            .map_err(|e| Refusal("internal", format!("nonce: {e}")))?;
        let kek = derive_kek(norm.as_bytes(), &salt)?;
        let cipher = ChaCha20Poly1305::new(Key::from_slice(&*kek));
        let aad = envelope_aad(
            source_pool_guid,
            encryption_root_guid,
            key_generation,
            "recovery",
        );
        let mut scratch = LockedKey32::from_slice(raw_key)?;
        let tag = cipher
            .encrypt_in_place_detached(
                Nonce::from_slice(&nonce_bytes),
                &aad,
                scratch.as_mut_slice(),
            )
            .map_err(|_| Refusal("internal", "envelope encryption failed".into()))?;
        let mut ct = [0u8; 48];
        ct[..32].copy_from_slice(scratch.as_array());
        ct[32..48].copy_from_slice(tag.as_slice());
        Ok(Self {
            version: ENVELOPE_VERSION,
            source_pool_guid: source_pool_guid.to_owned(),
            encryption_root_guid: encryption_root_guid.to_owned(),
            key_generation,
            kdf: KdfParams {
                alg: "argon2id-v19".into(),
                m_kib: ARGON2_M_KIB,
                t: ARGON2_T,
                p: ARGON2_P,
                out_len: ARGON2_OUT_LEN as u32,
                salt: BASE64URL_NOPAD.encode(&salt),
            },
            cipher: "chacha20-poly1305".into(),
            nonce: BASE64URL_NOPAD.encode(&nonce_bytes),
            ciphertext: BASE64URL_NOPAD.encode(&ct),
        })
    }

    /// Validates all v1 schema constraints before allocating or running Argon2id.
    pub fn validate(&self) -> Result<ValidatedEnvelope, Refusal> {
        let bad = |msg: &str| Refusal("envelope-corrupt", msg.into());
        if self.version != ENVELOPE_VERSION {
            return Err(bad("unsupported envelope version"));
        }
        if !valid_decimal_u64(&self.source_pool_guid)
            || !valid_decimal_u64(&self.encryption_root_guid)
            || self.key_generation == 0
        {
            return Err(bad("invalid envelope identity tuple"));
        }
        if self.kdf.alg != "argon2id-v19"
            || self.kdf.m_kib != ARGON2_M_KIB
            || self.kdf.t != ARGON2_T
            || self.kdf.p != ARGON2_P
            || self.kdf.out_len != ARGON2_OUT_LEN as u32
        {
            return Err(bad("unsupported envelope KDF parameters"));
        }
        if self.cipher != "chacha20-poly1305" {
            return Err(bad("unsupported envelope cipher"));
        }
        let salt_vec = BASE64URL_NOPAD
            .decode(self.kdf.salt.as_bytes())
            .map_err(|_| bad("invalid salt encoding"))?;
        let salt: [u8; 32] = salt_vec
            .try_into()
            .map_err(|_| bad("invalid salt length"))?;
        let nonce_vec = BASE64URL_NOPAD
            .decode(self.nonce.as_bytes())
            .map_err(|_| bad("invalid nonce encoding"))?;
        let nonce: [u8; 12] = nonce_vec
            .try_into()
            .map_err(|_| bad("invalid nonce length"))?;
        let ct = BASE64URL_NOPAD
            .decode(self.ciphertext.as_bytes())
            .map_err(|_| bad("invalid ciphertext encoding"))?;
        if ct.len() != 48 {
            return Err(bad("invalid ciphertext length"));
        }
        Ok((salt, nonce, ct))
    }

    /// Unwraps the 32-byte raw ZFS wrapping key using the owner's recovery key.
    /// Checks expected pool/root GUIDs when provided. Returns a combined
    /// `authentication-failed` error if the Poly1305 tag fails.
    pub fn unwrap(
        &self,
        recovery_key: &str,
        expected_pool_guid: Option<&str>,
        expected_root_guid: Option<&str>,
    ) -> Result<LockedKey32, Refusal> {
        let (salt, nonce, ct) = self.validate()?;
        if let Some(pg) = expected_pool_guid
            && self.source_pool_guid != pg
        {
            return Err(Refusal(
                "envelope-mismatch",
                "envelope sourcePoolGuid does not match pool".into(),
            ));
        }
        if let Some(rg) = expected_root_guid
            && self.encryption_root_guid != rg
        {
            return Err(Refusal(
                "envelope-mismatch",
                "envelope encryptionRootGuid does not match encryption root".into(),
            ));
        }
        let norm = normalize_recovery_key(recovery_key)?;
        let kek = derive_kek(norm.as_bytes(), &salt)?;
        let cipher = ChaCha20Poly1305::new(Key::from_slice(&*kek));
        let aad = envelope_aad(
            &self.source_pool_guid,
            &self.encryption_root_guid,
            self.key_generation,
            "recovery",
        );
        let mut out = LockedKey32::from_slice(&ct[..32])?;
        cipher
            .decrypt_in_place_detached(
                Nonce::from_slice(&nonce),
                &aad,
                out.as_mut_slice(),
                Tag::from_slice(&ct[32..48]),
            )
            .map_err(|_| {
                Refusal(
                    "authentication-failed",
                    "recovery key incorrect or envelope ciphertext damaged".into(),
                )
            })?;
        Ok(out)
    }

    /// Encodes as a base64url ZFS property value (≤ 1024 bytes).
    pub fn encode_property(&self) -> Result<String, Refusal> {
        self.validate()?;
        let json = serde_json::to_vec(self)
            .map_err(|e| Refusal("internal", format!("serialize envelope: {e}")))?;
        let encoded = BASE64URL_NOPAD.encode(&json);
        if encoded.len() > ENVELOPE_MAX_ENCODED_LEN {
            return Err(Refusal(
                "envelope-corrupt",
                "envelope exceeds 1024 B".into(),
            ));
        }
        Ok(encoded)
    }

    /// Decodes a base64url ZFS property value, checking length before allocation.
    pub fn decode_property(raw: &str) -> Result<Self, Refusal> {
        let trimmed = raw.trim();
        if trimmed.is_empty() || trimmed == "-" {
            return Err(Refusal(
                "envelope-missing",
                "no recovery envelope found on dataset".into(),
            ));
        }
        if trimmed.len() > ENVELOPE_MAX_ENCODED_LEN {
            return Err(Refusal(
                "envelope-corrupt",
                "recovery envelope exceeds maximum length".into(),
            ));
        }
        let bytes = BASE64URL_NOPAD
            .decode(trimmed.as_bytes())
            .map_err(|_| Refusal("envelope-corrupt", "invalid base64url envelope".into()))?;
        let env: Self = serde_json::from_slice(&bytes)
            .map_err(|_| Refusal("envelope-corrupt", "invalid JSON envelope".into()))?;
        env.validate()?;
        Ok(env)
    }

    /// Canonical SHA-256 hex digest of the encoded property (for B15 transfer pinning).
    pub fn sha256_hex(&self) -> Result<String, Refusal> {
        let prop = self.encode_property()?;
        let digest = Sha256::digest(prop.as_bytes());
        Ok(digest.iter().map(|b| format!("{b:02x}")).collect())
    }
}

/// Host-local passphrase slot (NEVER stored on pool properties or B15 metadata).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct LocalPassphraseSlot {
    pub key_generation: u64,
    pub kdf: KdfParams,
    pub nonce: String,
    pub ciphertext: String,
}

impl LocalPassphraseSlot {
    pub fn wrap(
        raw_key: &[u8; 32],
        passphrase: &str,
        pool_guid: &str,
        root_guid: &str,
        key_generation: u64,
    ) -> Result<Self, Refusal> {
        if !(8..=512).contains(&passphrase.len()) || passphrase.contains('\n') {
            return Err(Refusal(
                "request-invalid",
                "passphrase must be 8 to 512 characters with no newlines".into(),
            ));
        }
        let mut salt = [0u8; 32];
        let mut nonce_bytes = [0u8; 12];
        getrandom::fill(&mut salt).map_err(|e| Refusal("internal", format!("salt: {e}")))?;
        getrandom::fill(&mut nonce_bytes)
            .map_err(|e| Refusal("internal", format!("nonce: {e}")))?;
        let kek = derive_kek(passphrase.as_bytes(), &salt)?;
        let cipher = ChaCha20Poly1305::new(Key::from_slice(&*kek));
        let aad = envelope_aad(pool_guid, root_guid, key_generation, "passphrase");
        let mut scratch = LockedKey32::from_slice(raw_key)?;
        let tag = cipher
            .encrypt_in_place_detached(
                Nonce::from_slice(&nonce_bytes),
                &aad,
                scratch.as_mut_slice(),
            )
            .map_err(|_| Refusal("internal", "passphrase wrap failed".into()))?;
        let mut ct = [0u8; 48];
        ct[..32].copy_from_slice(scratch.as_array());
        ct[32..48].copy_from_slice(tag.as_slice());
        Ok(Self {
            key_generation,
            kdf: KdfParams {
                alg: "argon2id-v19".into(),
                m_kib: ARGON2_M_KIB,
                t: ARGON2_T,
                p: ARGON2_P,
                out_len: ARGON2_OUT_LEN as u32,
                salt: BASE64URL_NOPAD.encode(&salt),
            },
            nonce: BASE64URL_NOPAD.encode(&nonce_bytes),
            ciphertext: BASE64URL_NOPAD.encode(&ct),
        })
    }

    pub fn unwrap(
        &self,
        passphrase: &str,
        pool_guid: &str,
        root_guid: &str,
    ) -> Result<LockedKey32, Refusal> {
        let salt: [u8; 32] = BASE64URL_NOPAD
            .decode(self.kdf.salt.as_bytes())
            .ok()
            .and_then(|v| v.try_into().ok())
            .ok_or_else(|| Refusal("envelope-corrupt", "invalid passphrase salt".into()))?;
        let nonce: [u8; 12] = BASE64URL_NOPAD
            .decode(self.nonce.as_bytes())
            .ok()
            .and_then(|v| v.try_into().ok())
            .ok_or_else(|| Refusal("envelope-corrupt", "invalid passphrase nonce".into()))?;
        let ct = BASE64URL_NOPAD
            .decode(self.ciphertext.as_bytes())
            .map_err(|_| Refusal("envelope-corrupt", "invalid passphrase ciphertext".into()))?;
        let kek = derive_kek(passphrase.as_bytes(), &salt)?;
        let cipher = ChaCha20Poly1305::new(Key::from_slice(&*kek));
        let aad = envelope_aad(pool_guid, root_guid, self.key_generation, "passphrase");
        if ct.len() != 48 {
            return Err(Refusal(
                "envelope-corrupt",
                "invalid passphrase ciphertext length".into(),
            ));
        }
        let mut out = LockedKey32::from_slice(&ct[..32])?;
        cipher
            .decrypt_in_place_detached(
                Nonce::from_slice(&nonce),
                &aad,
                out.as_mut_slice(),
                Tag::from_slice(&ct[32..48]),
            )
            .map_err(|_| {
                Refusal(
                    "authentication-failed",
                    "passphrase incorrect or local key slot damaged".into(),
                )
            })?;
        Ok(out)
    }
}

/// Host-local ZFS pool key state file (`/var/lib/enzimos-server-system/pool-keys/zfs-<guid>.json`).
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct LocalZfsKeyState {
    pub pool_name: String,
    pub source_pool_guid: String,
    pub encryption_root_guid: String,
    pub active_envelope: RecoveryEnvelope,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pending_envelope: Option<RecoveryEnvelope>,
    /// Durable phase marker during two-phase key rotation (`staged`, `switching`, `switched`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rotation_phase: Option<String>,
    /// Whether the staged pending rotation changes the ZFS wrapping key.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pending_rotate_wrapping: Option<bool>,
    /// Whether the staged pending rotation retires the local passphrase slot.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pending_retire_passphrase: Option<bool>,
    /// Whether the staged pending rotation retires TPM2 auto-unlock.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pending_retire_tpm: Option<bool>,
    /// Base64url-encoded `systemd-creds` TPM2-sealed 32-byte raw key blob.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tpm_cred_b64: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub passphrase_slot: Option<LocalPassphraseSlot>,
}

/// Volatile pre-commit secret entry held strictly in locked process RAM (never on disk).
pub struct PendingSecret {
    pub recovery_key: LockedString,
    pub passphrase: Option<LockedString>,
    pub admin: String,
    pub session_id: String,
    pub confirmed: bool,
    pub created: Instant,
}

/// Session-bound, actively expired, zeroizing RAM store for creation & rotation secrets.
pub struct PendingSecretStore {
    entries: Mutex<HashMap<String, PendingSecret>>,
}

impl Default for PendingSecretStore {
    fn default() -> Self {
        Self::new()
    }
}

impl PendingSecretStore {
    pub fn new() -> Self {
        Self {
            entries: Mutex::new(HashMap::new()),
        }
    }

    fn sweep(map: &mut HashMap<String, PendingSecret>) {
        let now = Instant::now();
        map.retain(|_, v| now.duration_since(v.created) < PREP_TTL);
    }

    /// Generates a new 8×8 modhex recovery key, binds it to `(admin, session_id)`,
    /// and returns `(prep_id, recovery_key)` once.
    pub fn prepare(
        &self,
        admin: &str,
        session_id: &str,
        mut passphrase: Option<String>,
    ) -> Result<(String, LockedString), Refusal> {
        if let Some(ref p) = passphrase
            && (!(8..=512).contains(&p.len()) || p.contains('\n'))
        {
            if let Some(ref mut raw) = passphrase {
                raw.zeroize();
            }
            return Err(Refusal(
                "request-invalid",
                "passphrase must be 8 to 512 characters with no newlines".into(),
            ));
        }
        let locked_pass = match passphrase.as_mut() {
            Some(p) => {
                let locked = LockedString::from_str_secret(p);
                p.zeroize();
                Some(locked?)
            }
            None => None,
        };
        let key = generate_recovery_key()?;
        let stored_key = LockedString::from_str_secret(&key)?;
        let mut id_bytes = [0u8; 16];
        getrandom::fill(&mut id_bytes).map_err(|e| Refusal("internal", format!("prep id: {e}")))?;
        let prep_id = BASE64URL_NOPAD.encode(&id_bytes);
        let mut map = self.entries.lock().unwrap_or_else(|e| e.into_inner());
        Self::sweep(&mut map);
        if map.len() >= MAX_PENDING_PREPS {
            return Err(Refusal(
                "too-many-attempts",
                "too many pending encryption preparations; wait or cancel one".into(),
            ));
        }
        map.insert(
            prep_id.clone(),
            PendingSecret {
                recovery_key: stored_key,
                passphrase: locked_pass,
                admin: admin.to_owned(),
                session_id: session_id.to_owned(),
                confirmed: false,
                created: Instant::now(),
            },
        );
        Ok((prep_id, key))
    }

    /// Verifies that the initiating admin saved the recovery key by checking
    /// the last two 8-character modhex groups (constant-time compare).
    pub fn confirm(
        &self,
        prep_id: &str,
        admin: &str,
        session_id: &str,
        last_two_groups: &str,
    ) -> Result<(), Refusal> {
        let mut map = self.entries.lock().unwrap_or_else(|e| e.into_inner());
        Self::sweep(&mut map);
        let entry = map
            .get_mut(prep_id)
            .filter(|e| e.admin == admin && e.session_id == session_id)
            .ok_or_else(|| {
                Refusal(
                    "not-found",
                    "encryption preparation expired or belongs to another session".into(),
                )
            })?;
        let norm_stored = normalize_recovery_key(&entry.recovery_key)?;
        let expected_tail = &norm_stored.as_bytes()[48..64];
        let mut provided = LockedBytes::zeroed(16)?;
        let mut pos = 0usize;
        let mut overflow = false;
        for b in last_two_groups.trim().bytes() {
            if b == b'-' {
                continue;
            }
            if pos >= 16 {
                overflow = true;
                break;
            }
            provided.as_mut_bytes()[pos] = b.to_ascii_lowercase();
            pos += 1;
        }
        if overflow || pos != 16 || !bool::from(provided.as_bytes().ct_eq(expected_tail)) {
            return Err(Refusal(
                "confirmation-mismatch",
                "entered characters do not match the last two groups of the recovery key".into(),
            ));
        }
        entry.confirmed = true;
        Ok(())
    }

    /// Atomically removes and returns a confirmed `PendingSecret` for the
    /// initiating `(admin, session_id)`.
    pub fn consume(
        &self,
        prep_id: &str,
        admin: &str,
        session_id: &str,
    ) -> Result<PendingSecret, Refusal> {
        let mut map = self.entries.lock().unwrap_or_else(|e| e.into_inner());
        Self::sweep(&mut map);
        let entry = map
            .get(prep_id)
            .filter(|e| e.admin == admin && e.session_id == session_id)
            .ok_or_else(|| {
                Refusal(
                    "not-found",
                    "encryption preparation expired, already consumed, or belongs to another session"
                        .into(),
                )
            })?;
        if !entry.confirmed {
            return Err(Refusal(
                "confirmation-required",
                "confirm that you have saved the recovery key before proceeding".into(),
            ));
        }
        map.remove(prep_id).ok_or_else(|| {
            Refusal(
                "not-found",
                "encryption preparation already consumed".into(),
            )
        })
    }

    /// Purges and zeroizes all pending secrets belonging to `session_id` (on logout/expiry).
    pub fn purge_session(&self, session_id: &str) {
        let mut map = self.entries.lock().unwrap_or_else(|e| e.into_inner());
        map.retain(|_, v| v.session_id != session_id);
    }

    /// Purges and zeroizes all pending secrets belonging to any of `session_ids`.
    pub fn purge_sessions(&self, session_ids: &[String]) {
        if session_ids.is_empty() {
            return;
        }
        let mut map = self.entries.lock().unwrap_or_else(|e| e.into_inner());
        map.retain(|_, v| !session_ids.iter().any(|s| s == &v.session_id));
    }

    /// Actively sweeps and zeroizes expired entries (called periodically by background task).
    pub fn sweep_expired(&self) {
        let mut map = self.entries.lock().unwrap_or_else(|e| e.into_inner());
        Self::sweep(&mut map);
    }
}

/// Global process-local volatile secret store for the root service.
pub static PENDING_SECRETS: LazyLock<PendingSecretStore> = LazyLock::new(PendingSecretStore::new);

/// Verifies that no unencrypted disk-backed swap can page out secrets for this
/// process, fails closed if `/proc/swaps` cannot be read, enforces and asserts
/// `PR_GET_DUMPABLE == 0` and `RLIMIT_CORE == (0, 0)`.
pub fn check_secret_environment() -> Result<(), Refusal> {
    let cgroup_swap_zero = cgroup_swap_max_is_zero();
    if !cgroup_swap_zero {
        let swaps = std::fs::read_to_string("/proc/swaps")
            .map_err(|e| Refusal("swap-unsafe", format!("cannot read /proc/swaps: {e}")))?;
        check_swap_safe_with(&swaps, false)?;
    }
    crate::disable_dumps().map_err(|e| Refusal("internal", format!("disable dumps: {e}")))?;
    crate::assert_dumps_disabled()
        .map_err(|e| Refusal("internal", format!("dump hardening assertion failed: {e}")))?;
    Ok(())
}

fn cgroup_swap_max_is_zero() -> bool {
    let Ok(cg) = std::fs::read_to_string("/proc/self/cgroup") else {
        return false;
    };
    let Some(rel) = cg.lines().find_map(|l| l.strip_prefix("0::")) else {
        return false;
    };
    let path = PathBuf::from("/sys/fs/cgroup")
        .join(rel.trim_start_matches('/'))
        .join("memory.swap.max");
    std::fs::read_to_string(path)
        .map(|v| v.trim() == "0")
        .unwrap_or(false)
}

/// Pure testable check: returns `Ok(())` when either `cgroup_swap_zero` is true
/// (`MemorySwapMax=0`) or `/proc/swaps` has no disk-backed swap (zram-only or empty).
pub fn check_swap_safe_with(proc_swaps: &str, cgroup_swap_zero: bool) -> Result<(), Refusal> {
    if cgroup_swap_zero {
        return Ok(());
    }
    for line in proc_swaps.lines().skip(1) {
        let dev = line.split_whitespace().next().unwrap_or("");
        if dev.is_empty() {
            continue;
        }
        let is_zram = dev.starts_with("/dev/zram");
        if !is_zram {
            return Err(Refusal(
                "swap-unsafe",
                format!("disk-backed swap ({dev}) is active without MemorySwapMax=0"),
            ));
        }
    }
    Ok(())
}

/// Pipes `raw_key` (exact 32 bytes, binary-safe including NUL and newline) over
/// a private OS pipe to `program`, closes stdin (EOF), and verifies both the
/// write and child exit status. Never logs key material.
pub fn run_with_raw_key(
    program: &str,
    args: &[&str],
    raw_key: &[u8; 32],
) -> Result<String, Refusal> {
    run_with_secret_bytes(program, args, raw_key)
}

/// Pipes `secret` bytes over a private OS pipe to `program` and closes stdin.
pub fn run_with_secret_bytes(
    program: &str,
    args: &[&str],
    secret: &[u8],
) -> Result<String, Refusal> {
    let mut child = Command::new(program)
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| Refusal("command-failed", format!("{program}: {e}")))?;
    let write_res = {
        let mut stdin = child
            .stdin
            .take()
            .ok_or_else(|| Refusal("internal", format!("{program}: missing stdin pipe")))?;
        stdin.write_all(secret).and_then(|()| stdin.flush())
    };
    let output = child
        .wait_with_output()
        .map_err(|e| Refusal("command-failed", format!("{program}: {e}")))?;
    if let Err(e) = write_res {
        return Err(Refusal(
            "command-failed",
            format!("{program}: failed piping key material: {e}"),
        ));
    }
    if !output.status.success() {
        let err = String::from_utf8_lossy(&output.stderr);
        let msg = err.lines().last().unwrap_or("command failed").trim();
        return Err(Refusal("command-failed", format!("{program}: {msg}")));
    }
    Ok(String::from_utf8_lossy(&output.stdout).into_owned())
}

static MEMFD_SPAWN_LOCK: Mutex<()> = Mutex::new(());

/// RAII guard that unconditionally overwrites an anonymous memfd with zeros
/// before closing on EVERY exit path (normal return, early error, or panic).
struct MemfdGuard {
    file: std::fs::File,
    len: usize,
}

impl Drop for MemfdGuard {
    fn drop(&mut self) {
        use std::io::Seek;
        let zeros = [0u8; 256];
        let _ = self.file.seek(std::io::SeekFrom::Start(0));
        let mut rem = self.len;
        while rem > 0 {
            let chunk = rem.min(zeros.len());
            if self.file.write_all(&zeros[..chunk]).is_err() {
                break;
            }
            rem -= chunk;
        }
        let _ = self.file.flush();
    }
}

/// Passes `memfd_secret` via an anonymous in-memory `memfd_create(CLOEXEC)`
/// descriptor (`/proc/self/fd/<fd>`, never touching `/run` or any filesystem).
/// `FD_CLOEXEC` is cleared only in the intended child via `pre_exec`, so no
/// other concurrently spawned process can inherit it, and `MemfdGuard` wipes
/// the memfd with zeros on all exit paths.
pub fn run_with_memfd_key(
    program: &str,
    args_before: &[&str],
    key_flag: &str,
    args_after: &[&str],
    memfd_secret: &[u8],
    stdin_secret: Option<&[u8]>,
) -> Result<String, Refusal> {
    use std::io::Seek;
    use std::os::fd::AsRawFd;

    let _guard = MEMFD_SPAWN_LOCK
        .lock()
        .map_err(|_| Refusal("internal", "memfd lock poisoned".into()))?;
    let owned = rustix::fs::memfd_create("enzimos-key", rustix::fs::MemfdFlags::CLOEXEC)
        .map_err(|e| Refusal("internal", format!("memfd_create: {e}")))?;
    let mut memfd = MemfdGuard {
        file: std::fs::File::from(owned),
        len: memfd_secret.len(),
    };
    memfd
        .file
        .write_all(memfd_secret)
        .and_then(|()| memfd.file.flush())
        .and_then(|()| memfd.file.seek(std::io::SeekFrom::Start(0)).map(|_| ()))
        .map_err(|e| Refusal("internal", format!("memfd write: {e}")))?;

    let raw_fd = memfd.file.as_raw_fd();
    let fd_path = format!("/proc/self/fd/{raw_fd}");
    let mut cmd = Command::new(program);
    cmd.args(args_before);
    if !key_flag.is_empty() {
        cmd.arg(key_flag);
    }
    cmd.arg(&fd_path)
        .args(args_after)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    if stdin_secret.is_some() {
        cmd.stdin(Stdio::piped());
    } else {
        cmd.stdin(Stdio::null());
    }
    // Clear FD_CLOEXEC only in this intended child process right before execve.
    crate::clear_cloexec_for_child(&mut cmd, raw_fd);
    let mut child = cmd
        .spawn()
        .map_err(|e| Refusal("command-failed", format!("{program}: {e}")))?;
    let write_res = if let Some(bytes) = stdin_secret {
        let mut stdin = child
            .stdin
            .take()
            .ok_or_else(|| Refusal("internal", format!("{program}: missing stdin pipe")))?;
        stdin.write_all(bytes).and_then(|()| stdin.flush())
    } else {
        Ok(())
    };
    let output = child
        .wait_with_output()
        .map_err(|e| Refusal("command-failed", format!("{program}: {e}")))?;
    drop(memfd);
    drop(_guard);

    if let Err(e) = write_res {
        return Err(Refusal(
            "command-failed",
            format!("{program}: failed piping key material: {e}"),
        ));
    }
    if !output.status.success() {
        let err = String::from_utf8_lossy(&output.stderr);
        let msg = err.lines().last().unwrap_or("command failed").trim();
        return Err(Refusal("command-failed", format!("{program}: {msg}")));
    }
    Ok(String::from_utf8_lossy(&output.stdout).into_owned())
}

/// Checks whether Secure Boot is enabled, EFI `SetupMode == 0`, the PCR signing
/// public key exists, and `/dev/tpmrm0` is present.
pub fn tpm_seal_preconditions() -> Result<(), Refusal> {
    if !Path::new("/dev/tpmrm0").exists() {
        return Err(Refusal(
            "no-tpm",
            "this server has no TPM 2.0 device".into(),
        ));
    }
    if !Path::new(PCR_PUBLIC_KEY).exists() {
        return Err(Refusal(
            "secure-boot-required",
            "PCR signing public key is not installed".into(),
        ));
    }
    if crate::boot::current().0 != Some(true) {
        return Err(Refusal(
            "secure-boot-required",
            "Secure Boot must be enabled to seal pool keys to the TPM".into(),
        ));
    }
    let setup_mode =
        Path::new("/sys/firmware/efi/efivars/SetupMode-8be4df61-93ca-11d2-aa0d-00e098032b8c");
    let bytes = std::fs::read(setup_mode).map_err(|e| {
        Refusal(
            "secure-boot-required",
            format!("cannot read EFI SetupMode variable: {e}"),
        )
    })?;
    if bytes.get(4).copied() != Some(0) {
        return Err(Refusal(
            "secure-boot-required",
            "firmware is still in Secure Boot Setup Mode (SetupMode != 0)".into(),
        ));
    }
    Ok(())
}

/// Seals a 32-byte raw ZFS key with `systemd-creds encrypt` bound to PCR 7 and
/// signed PCR 11 (`PCR_PUBLIC_KEY`), returning a base64url blob.
pub fn seal_zfs_key_tpm(pool_guid: &str, raw_key: &[u8; 32]) -> Result<String, Refusal> {
    tpm_seal_preconditions()?;
    let cred_name = format!("enzimos-pool-{pool_guid}");
    let mut child = Command::new("systemd-creds")
        .args([
            "encrypt",
            "--with-key=tpm2",
            "--tpm2-device=auto",
            "--tpm2-pcrs=7",
            &format!("--tpm2-public-key={PCR_PUBLIC_KEY}"),
            "--tpm2-public-key-pcrs=11",
            &format!("--name={cred_name}"),
            "-",
            "-",
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| Refusal("tpm-failed", format!("systemd-creds: {e}")))?;
    let write_res = {
        let mut stdin = child
            .stdin
            .take()
            .ok_or_else(|| Refusal("internal", "systemd-creds stdin".into()))?;
        stdin.write_all(raw_key).and_then(|()| stdin.flush())
    };
    let output = child
        .wait_with_output()
        .map_err(|e| Refusal("tpm-failed", format!("systemd-creds: {e}")))?;
    if write_res.is_err() || !output.status.success() || output.stdout.is_empty() {
        let err = String::from_utf8_lossy(&output.stderr);
        return Err(Refusal(
            "tpm-failed",
            format!(
                "TPM2 seal failed: {}",
                err.lines().last().unwrap_or("unknown error").trim()
            ),
        ));
    }
    Ok(BASE64URL_NOPAD.encode(&output.stdout))
}

/// Unseals a base64url `systemd-creds` TPM2 blob back to the 32-byte raw ZFS key,
/// reading directly into a dedicated page-locked buffer without intermediate `Vec<u8>` copies.
pub fn unseal_zfs_key_tpm(pool_guid: &str, cred_b64: &str) -> Result<LockedKey32, Refusal> {
    let blob = BASE64URL_NOPAD
        .decode(cred_b64.as_bytes())
        .map_err(|_| Refusal("tpm-refused", "invalid TPM credential encoding".into()))?;
    let cred_name = format!("enzimos-pool-{pool_guid}");
    let mut child = Command::new("systemd-creds")
        .args(["decrypt", &format!("--name={cred_name}"), "-", "-"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|e| Refusal("tpm-refused", format!("systemd-creds: {e}")))?;
    let write_res = {
        let mut stdin = child
            .stdin
            .take()
            .ok_or_else(|| Refusal("internal", "systemd-creds stdin".into()))?;
        stdin.write_all(&blob).and_then(|()| stdin.flush())
    };
    // Read directly into a 33-byte locked page to detect exact 32-byte EOF without unlocked Vec<u8>.
    let mut locked_out = LockedBytes::zeroed(33)?;
    let mut total = 0usize;
    let read_res = if let Some(mut stdout) = child.stdout.take() {
        let buf = locked_out.as_mut_bytes();
        loop {
            match stdout.read(&mut buf[total..]) {
                Ok(0) => break Ok(()),
                Ok(n) => {
                    total += n;
                    if total == buf.len() {
                        break Ok(());
                    }
                }
                Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
                Err(e) => break Err(e),
            }
        }
    } else {
        Err(std::io::Error::other("missing stdout pipe"))
    };
    let status = child
        .wait()
        .map_err(|e| Refusal("tpm-refused", format!("systemd-creds: {e}")))?;
    if write_res.is_err() || read_res.is_err() || !status.success() || total != 32 {
        return Err(Refusal(
            "tpm-refused",
            "TPM2 refused to unseal pool key (boot chain or PCR state changed)".into(),
        ));
    }
    LockedKey32::from_slice(&locked_out.as_bytes()[..32])
}

/// Persists `LocalZfsKeyState` atomically with mode `0600` in `POOL_KEYS_DIR`.
pub fn save_local_zfs_state(state: &LocalZfsKeyState) -> Result<(), Refusal> {
    save_local_zfs_state_in(Path::new(POOL_KEYS_DIR), state)
}

pub fn save_local_zfs_state_in(dir: &Path, state: &LocalZfsKeyState) -> Result<(), Refusal> {
    use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
    std::fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(dir)
        .map_err(|e| Refusal("state-write-failed", e.to_string()))?;
    let path = dir.join(format!("zfs-{}.json", state.source_pool_guid));
    let tmp = dir.join(format!(".zfs-{}.json.tmp", state.source_pool_guid));
    let body = serde_json::to_vec_pretty(state)
        .map_err(|e| Refusal("state-write-failed", e.to_string()))?;
    let mut f = std::fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .mode(0o600)
        .open(&tmp)
        .map_err(|e| Refusal("state-write-failed", e.to_string()))?;
    f.write_all(&body)
        .and_then(|()| f.sync_all())
        .map_err(|e| Refusal("state-write-failed", e.to_string()))?;
    std::fs::rename(&tmp, &path).map_err(|e| Refusal("state-write-failed", e.to_string()))?;
    let dir_file =
        std::fs::File::open(dir).map_err(|e| Refusal("state-write-failed", e.to_string()))?;
    dir_file
        .sync_all()
        .map_err(|e| Refusal("state-write-failed", e.to_string()))?;
    Ok(())
}

pub fn load_local_zfs_state(pool_guid: &str) -> Result<LocalZfsKeyState, Refusal> {
    load_local_zfs_state_in(Path::new(POOL_KEYS_DIR), pool_guid)
}

pub fn load_local_zfs_state_in(dir: &Path, pool_guid: &str) -> Result<LocalZfsKeyState, Refusal> {
    let path = dir.join(format!("zfs-{pool_guid}.json"));
    let data = match std::fs::read(&path) {
        Ok(d) => d,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            return Err(Refusal(
                "envelope-missing",
                "local pool key state not found".into(),
            ));
        }
        Err(e) => {
            return Err(Refusal(
                "state-read-failed",
                format!("cannot read local pool key state: {e}"),
            ));
        }
    };
    serde_json::from_slice(&data)
        .map_err(|_| Refusal("envelope-corrupt", "local pool key state damaged".into()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recovery_key_format_and_normalization() {
        let key = generate_recovery_key().unwrap();
        assert_eq!(key.len(), 71);
        assert_eq!(key.split('-').count(), 8);
        assert!(key.split('-').all(|g| g.len() == 8));
        let norm = normalize_recovery_key(&key.to_uppercase()).unwrap();
        assert_eq!(norm.len(), 64);
        assert_eq!(&*format_recovery_key(&norm).unwrap(), &*key);
        assert!(normalize_recovery_key("not-valid-modhex").is_err());
    }

    #[test]
    fn envelope_round_trip_binary_edge_cases_and_tamper_errors() {
        // Raw key containing NUL (0x00) and newline (0x0a) bytes.
        let mut raw = [0u8; 32];
        for (i, b) in raw.iter_mut().enumerate() {
            *b = match i {
                0 => 0x00,
                1 => 0x0a,
                2 => 0x0d,
                _ => (i as u8).wrapping_mul(37),
            };
        }
        let rec = generate_recovery_key().unwrap();
        let env = RecoveryEnvelope::wrap(&raw, &rec, "123456789", "987654321", 1).unwrap();
        let prop = env.encode_property().unwrap();
        assert!(prop.len() <= ENVELOPE_MAX_ENCODED_LEN);

        let decoded = RecoveryEnvelope::decode_property(&prop).unwrap();
        let unwrapped = decoded
            .unwrap(&rec, Some("123456789"), Some("987654321"))
            .unwrap();
        assert_eq!(*unwrapped, raw);

        // Wrong recovery key -> combined authentication-failed.
        let wrong = generate_recovery_key().unwrap();
        assert_eq!(
            decoded
                .unwrap(&wrong, Some("123456789"), Some("987654321"))
                .unwrap_err()
                .0,
            "authentication-failed"
        );

        // Pool GUID mismatch -> envelope-mismatch (before KDF).
        assert_eq!(
            decoded
                .unwrap(&rec, Some("999999"), Some("987654321"))
                .unwrap_err()
                .0,
            "envelope-mismatch"
        );

        // Missing property -> envelope-missing.
        assert_eq!(
            RecoveryEnvelope::decode_property("-").unwrap_err().0,
            "envelope-missing"
        );
    }

    #[test]
    fn volatile_pending_secret_store_enforces_session_binding_and_confirmation() {
        let store = PendingSecretStore::new();
        let (prep_id, key) = store
            .prepare("anna", "sess-1", Some("my-passphrase".into()))
            .unwrap();
        // Unconfirmed cannot be consumed.
        assert_eq!(
            store.consume(&prep_id, "anna", "sess-1").err().unwrap().0,
            "confirmation-required"
        );
        // Different session cannot confirm.
        let tail: String = key.split('-').skip(6).collect::<Vec<_>>().join("-");
        assert_eq!(
            store
                .confirm(&prep_id, "anna", "sess-2", &tail)
                .unwrap_err()
                .0,
            "not-found"
        );
        // Wrong tail fails confirmation.
        assert_eq!(
            store
                .confirm(&prep_id, "anna", "sess-1", "cccccccc-cccccccc")
                .unwrap_err()
                .0,
            "confirmation-mismatch"
        );
        // Correct tail confirms, then single-use consume succeeds once.
        store.confirm(&prep_id, "anna", "sess-1", &tail).unwrap();
        let secret = store.consume(&prep_id, "anna", "sess-1").unwrap();
        assert_eq!(secret.recovery_key.as_str(), &*key);
        assert_eq!(secret.passphrase.as_deref(), Some("my-passphrase"));
        // Replay fails with not-found (distinct from confirmation-required).
        assert_eq!(
            store.consume(&prep_id, "anna", "sess-1").err().unwrap().0,
            "not-found"
        );

        // Logout purges pending secrets.
        let (prep2, _) = store.prepare("anna", "sess-3", None).unwrap();
        store.purge_session("sess-3");
        assert_eq!(
            store
                .confirm(&prep2, "anna", "sess-3", &tail)
                .unwrap_err()
                .0,
            "not-found"
        );
    }

    #[test]
    fn memfd_key_passes_binary_bytes_without_filesystem_path() {
        let mut raw = [0x55u8; 32];
        raw[0] = 0x00;
        raw[7] = 0x0a;
        raw[31] = 0x00;
        let out = run_with_memfd_key("wc", &["-c"], "", &[], &raw, None).unwrap();
        // `wc -c <fd_path>` prints "<bytes> <path>"
        assert_eq!(out.split_whitespace().next(), Some("32"));
    }

    #[test]
    fn memfd_stays_private_and_is_wiped_on_error() {
        use std::os::fd::AsRawFd;
        use std::os::unix::fs::FileExt;
        let fd = rustix::fs::memfd_create("enzimos-key", rustix::fs::MemfdFlags::CLOEXEC).unwrap();
        let observer = std::fs::File::from(fd);
        let fail = || -> std::io::Result<()> {
            let mut guard = MemfdGuard {
                file: observer.try_clone()?,
                len: 513,
            };
            guard.file.write_all(&[0x5a; 513])?;
            let path = format!("/proc/self/fd/{}", guard.file.as_raw_fd());
            let mut intended = Command::new("wc");
            intended.args(["-c", &path]);
            crate::clear_cloexec_for_child(&mut intended, guard.file.as_raw_fd());
            assert!(intended.output()?.status.success());
            assert!(
                !Command::new("readlink")
                    .arg(path)
                    .output()?
                    .status
                    .success()
            );
            Err(std::io::Error::other("operation interrupted"))
        };
        assert!(fail().is_err());
        let mut bytes = [1; 513];
        observer.read_exact_at(&mut bytes, 0).unwrap();
        assert_eq!(bytes, [0; 513]);
    }

    #[test]
    fn locked_allocation_failure_is_not_a_passphrase_fallback() {
        const CHILD: &str = "ENZIM_TEST_NO_MEMLOCK";
        if std::env::var_os(CHILD).is_some() {
            assert!(matches!(
                try_normalize_recovery_key("passphrase"),
                Err(Refusal("memory-lock-failed", _))
            ));
            return;
        }
        let status = Command::new("prlimit")
            .arg("--memlock=0")
            .arg(std::env::current_exe().unwrap())
            .arg("locked_allocation_failure_is_not_a_passphrase_fallback")
            .env(CHILD, "1")
            .status()
            .unwrap();
        assert!(status.success());
    }

    #[test]
    fn runtime_dump_hardening_asserts_rlimit_and_dumpable() {
        crate::disable_dumps().unwrap();
        crate::assert_dumps_disabled().unwrap();
    }

    #[test]
    fn swap_safety_refuses_disk_swap_without_cgroup_limit() {
        let empty = "Filename\tType\tSize\tUsed\tPriority\n";
        assert!(check_swap_safe_with(empty, false).is_ok());
        let zram = "Filename\tType\tSize\tUsed\tPriority\n/dev/zram0 partition 4194300 0 100\n";
        assert!(check_swap_safe_with(zram, false).is_ok());
        let disk = "Filename\tType\tSize\tUsed\tPriority\n/dev/nvme0n1p2 partition 4194300 0 -2\n";
        assert_eq!(
            check_swap_safe_with(disk, false).unwrap_err().0,
            "swap-unsafe"
        );
        assert!(check_swap_safe_with(disk, true).is_ok());
    }

    #[test]
    fn raw_key_pipe_passes_nul_and_newline_bytes_intact() {
        let mut raw = [0x42u8; 32];
        raw[0] = 0x00;
        raw[5] = 0x0a;
        raw[31] = 0x00;
        let out = run_with_raw_key("wc", &["-c"], &raw).unwrap();
        assert_eq!(out.trim(), "32");
    }

    #[test]
    fn locked_buffers_occupy_distinct_pages_and_stay_stable_across_moves() {
        let k1 = generate_raw_key().unwrap();
        let k2 = generate_raw_key().unwrap();
        let p1 = k1.as_array().as_ptr() as usize;
        let p2 = k2.as_array().as_ptr() as usize;
        // Dedicated page-aligned mmap ensures distinct 4 KiB pages (no shared munlock).
        assert_eq!(p1 % 4096, 0);
        assert_eq!(p2 % 4096, 0);
        assert_ne!(p1 / 4096, p2 / 4096);
        let k2_copy = *k2.as_array();
        drop(k1);
        // Dropping k1 must never affect k2's page.
        assert_eq!(*k2.as_array(), k2_copy);
        let moved = k2;
        assert_eq!(moved.as_array().as_ptr() as usize, p2);

        let s = generate_recovery_key().unwrap();
        let s_before = s.as_bytes().as_ptr() as usize;
        assert_eq!(s_before % 4096, 0);
        let s_moved = s;
        assert_eq!(s_moved.as_bytes().as_ptr() as usize, s_before);
    }

    #[test]
    fn pending_secret_store_bulk_purge_and_sweep() {
        let store = PendingSecretStore::new();
        let (p1, k1) = store.prepare("anna", "s-a", None).unwrap();
        let (p2, k2) = store.prepare("anna", "s-b", None).unwrap();
        let (p3, k3) = store.prepare("anna", "s-c", None).unwrap();
        store.purge_sessions(&["s-a".into(), "s-b".into()]);
        let tail = |k: &str| k.split('-').skip(6).collect::<Vec<_>>().join("-");
        assert_eq!(
            store.confirm(&p1, "anna", "s-a", &tail(&k1)).unwrap_err().0,
            "not-found"
        );
        assert_eq!(
            store.confirm(&p2, "anna", "s-b", &tail(&k2)).unwrap_err().0,
            "not-found"
        );
        // s-c remains intact and sweep_expired does not evict fresh entries.
        store.sweep_expired();
        assert!(store.confirm(&p3, "anna", "s-c", &tail(&k3)).is_ok());
    }

    #[test]
    fn local_zfs_state_distinguishes_missing_from_corrupt() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(
            load_local_zfs_state_in(dir.path(), "999").unwrap_err().0,
            "envelope-missing"
        );
        std::fs::write(dir.path().join("zfs-123.json"), b"{not valid json").unwrap();
        assert_eq!(
            load_local_zfs_state_in(dir.path(), "123").unwrap_err().0,
            "envelope-corrupt"
        );
    }
}
