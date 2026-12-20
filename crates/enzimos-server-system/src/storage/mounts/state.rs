use super::{Profile, Result, StateFiles};
use chacha20poly1305::{KeyInit, XChaCha20Poly1305, aead::Aead};
use std::fs::{self, File};
use std::io::Write;
use std::os::unix::fs::DirBuilderExt;

fn random<const N: usize>() -> Result<[u8; N]> {
    let mut value = [0; N];
    getrandom::fill(&mut value).map_err(|_| "Random source unavailable")?;
    Ok(value)
}
fn cipher(state: &StateFiles, create: bool) -> Result<XChaCha20Poly1305> {
    let dir = state.mounts_dir();
    let path = dir.join("key");
    if create && !path.try_exists()? {
        let mut key = tempfile::NamedTempFile::new_in(&dir)?;
        key.write_all(&random::<32>()?)?;
        key.as_file().sync_all()?;
        key.persist_noclobber(&path)?;
        File::open(&dir)?.sync_all()?;
    }
    XChaCha20Poly1305::new_from_slice(&fs::read(path)?).map_err(|_| "Invalid mount key".into())
}

pub(super) fn load(state: &StateFiles) -> Result<Vec<Profile>> {
    let data = match fs::read(state.mounts_dir().join("profiles")) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(vec![]),
        other => other?,
    };
    let (nonce, body) = data
        .split_at_checked(24)
        .ok_or("Incomplete mount settings")?;
    let plain = cipher(state, false)?
        .decrypt(nonce.into(), body)
        .map_err(|_| "Mount settings failed authentication")?;
    Ok(serde_json::from_slice(&plain)?)
}
pub(super) fn save(state: &StateFiles, profiles: &[Profile]) -> Result<()> {
    let dir = state.mounts_dir();
    fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(&dir)?;
    let nonce = random::<24>()?;
    let data = cipher(state, true)?
        .encrypt((&nonce).into(), serde_json::to_vec(profiles)?.as_slice())
        .map_err(|_| "Cannot protect mount settings")?;
    let mut file = tempfile::NamedTempFile::new_in(&dir)?;
    file.write_all(&nonce)?;
    file.write_all(&data)?;
    file.as_file().sync_all()?;
    file.persist(dir.join("profiles"))?;
    File::open(dir)?.sync_all()?;
    Ok(())
}
