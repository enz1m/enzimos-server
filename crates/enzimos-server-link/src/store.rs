//! Paired servers kept in the user's Secret Service keyring: the whole
//! pairing (CA, device certificate and key, credentials) is one secret per
//! server, so nothing about a server is readable while the keyring is locked.

use std::collections::{BTreeMap, HashMap};
use std::time::Duration;

use crate::Paired;

/// The keyring schema of a pairing.
pub const SCHEMA: &str = "dev.enzim.ServerLink.Pairing";
const TIMEOUT: Duration = Duration::from_secs(90);

/// A server's identity: the first 16 hex digits of its CA's fingerprint.
pub fn server_id(paired: &Paired) -> String {
    crate::client::fingerprint(&paired.ca_pem)
        .map(|fp| fp[..16].to_owned())
        .unwrap_or_default()
}

/// Where pairings are kept.
pub trait Store: Send + Sync {
    fn load(
        &self,
    ) -> impl std::future::Future<Output = Result<BTreeMap<String, Paired>, String>> + Send;
    fn save(
        &self,
        id: &str,
        paired: &Paired,
    ) -> impl std::future::Future<Output = Result<(), String>> + Send;
    fn remove(&self, id: &str) -> impl std::future::Future<Output = Result<(), String>> + Send;
}

/// The user's Secret Service keyring.
pub struct Keyring;

async fn keyring() -> Result<oo7::Keyring, String> {
    let keyring = tokio::time::timeout(TIMEOUT, oo7::Keyring::new())
        .await
        .map_err(|_| "the keyring did not answer".to_owned())?
        .map_err(|e| e.to_string())?;
    if keyring.is_locked().await.unwrap_or(false) {
        keyring.unlock().await.map_err(|e| e.to_string())?;
    }
    Ok(keyring)
}

impl Store for Keyring {
    async fn load(&self) -> Result<BTreeMap<String, Paired>, String> {
        let keyring = keyring().await?;
        let items = keyring
            .search_items(&HashMap::from([("xdg:schema", SCHEMA)]))
            .await
            .map_err(|e| e.to_string())?;
        let mut servers = BTreeMap::new();
        for item in items {
            if item.is_locked().await.unwrap_or(true) {
                item.unlock().await.map_err(|e| e.to_string())?;
            }
            let secret = item.secret().await.map_err(|e| e.to_string())?;
            match serde_json::from_slice::<Paired>(secret.as_bytes()) {
                Ok(paired) => {
                    servers.insert(server_id(&paired), paired);
                }
                Err(e) => eprintln!("enzimos-server-link: unreadable pairing skipped: {e}"),
            }
        }
        Ok(servers)
    }

    async fn save(&self, id: &str, paired: &Paired) -> Result<(), String> {
        let keyring = keyring().await?;
        let secret = serde_json::to_vec(paired).map_err(|e| e.to_string())?;
        keyring
            .create_item(
                &format!("enzimOS Server {}", paired.info.server),
                &HashMap::from([("xdg:schema", SCHEMA), ("server", id)]),
                oo7::Secret::blob(&secret),
                true,
            )
            .await
            .map_err(|e| e.to_string())
    }

    async fn remove(&self, id: &str) -> Result<(), String> {
        let keyring = keyring().await?;
        keyring
            .delete(&HashMap::from([("xdg:schema", SCHEMA), ("server", id)]))
            .await
            .map_err(|e| e.to_string())
    }
}

/// Pairings in a private file, for tests and machines without a keyring
/// service.
pub struct File(pub std::path::PathBuf);

impl File {
    fn read(&self) -> Result<BTreeMap<String, Paired>, String> {
        match std::fs::read(&self.0) {
            Ok(bytes) => serde_json::from_slice(&bytes).map_err(|e| e.to_string()),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(BTreeMap::new()),
            Err(e) => Err(e.to_string()),
        }
    }

    fn write(&self, servers: &BTreeMap<String, Paired>) -> Result<(), String> {
        use std::io::Write;
        use std::os::unix::fs::OpenOptionsExt;
        let tmp = self.0.with_extension("tmp");
        let mut file = std::fs::OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .mode(0o600)
            .open(&tmp)
            .map_err(|e| e.to_string())?;
        file.write_all(&serde_json::to_vec(servers).map_err(|e| e.to_string())?)
            .and_then(|()| file.sync_all())
            .map_err(|e| e.to_string())?;
        std::fs::rename(&tmp, &self.0).map_err(|e| e.to_string())
    }
}

impl Store for File {
    async fn load(&self) -> Result<BTreeMap<String, Paired>, String> {
        self.read()
    }

    async fn save(&self, id: &str, paired: &Paired) -> Result<(), String> {
        let mut servers = self.read()?;
        servers.insert(id.to_owned(), paired.clone());
        self.write(&servers)
    }

    async fn remove(&self, id: &str) -> Result<(), String> {
        let mut servers = self.read()?;
        servers.remove(id);
        self.write(&servers)
    }
}
