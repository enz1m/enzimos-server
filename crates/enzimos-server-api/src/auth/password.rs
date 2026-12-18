//! Argon2id password hashing with a bound on concurrent hashes, so a burst of
//! sign-in attempts cannot exhaust memory.

use std::sync::Arc;

use argon2::password_hash::{PasswordHash, PasswordHasher, PasswordVerifier, SaltString};
use argon2::{Algorithm, Argon2, Params, Version};
use tokio::sync::Semaphore;

use crate::error::{Error, Result};
use crate::random;

/// Shortest accepted password, in characters.
pub const MIN_LENGTH: usize = 12;
/// Longest accepted password, in bytes; longer input is refused before hashing.
pub const MAX_LENGTH: usize = 1024;

#[derive(Clone)]
pub struct Hasher {
    params: Params,
    permits: Arc<Semaphore>,
    /// A valid hash of a random password, verified for unknown accounts so a
    /// response does not reveal whether an account exists.
    decoy: Arc<String>,
}

impl Hasher {
    /// Production cost: 64 MiB, three passes, one lane; two hashes at a time.
    pub fn production() -> Self {
        Self::with(
            Params::new(64 * 1024, 3, 1, None).expect("valid argon2 parameters"),
            2,
        )
    }

    /// Cheap parameters for tests.
    pub fn for_tests() -> Self {
        Self::with(
            Params::new(256, 1, 1, None).expect("valid argon2 parameters"),
            4,
        )
    }

    fn with(params: Params, concurrency: usize) -> Self {
        let argon = Argon2::new(Algorithm::Argon2id, Version::V0x13, params.clone());
        let salt = SaltString::encode_b64(&random::bytes::<16>()).expect("valid salt");
        let decoy = argon
            .hash_password(random::token().as_bytes(), &salt)
            .expect("hashing works")
            .to_string();
        Self {
            params,
            permits: Arc::new(Semaphore::new(concurrency)),
            decoy: Arc::new(decoy),
        }
    }

    /// A slot of the shared limit. It moves into the blocking work, so a
    /// caller that gives up waiting doesn't free the slot while that work
    /// still runs.
    async fn permit(&self) -> Result<tokio::sync::OwnedSemaphorePermit> {
        self.permits
            .clone()
            .acquire_owned()
            .await
            .map_err(Error::internal)
    }

    pub async fn hash(&self, password: String) -> Result<String> {
        let permit = self.permit().await?;
        let params = self.params.clone();
        tokio::task::spawn_blocking(move || {
            let _permit = permit;
            let salt = SaltString::encode_b64(&random::bytes::<16>()).map_err(Error::internal)?;
            Argon2::new(Algorithm::Argon2id, Version::V0x13, params)
                .hash_password(password.as_bytes(), &salt)
                .map(|h| h.to_string())
                .map_err(Error::internal)
        })
        .await
        .map_err(Error::internal)?
    }

    /// Runs `work`, which verifies passwords, within the same limit as
    /// sign-ins, so the server never verifies more at once.
    pub async fn limited<T: Send + 'static>(
        &self,
        work: impl FnOnce() -> T + Send + 'static,
    ) -> Result<T> {
        let permit = self.permit().await?;
        tokio::task::spawn_blocking(move || {
            let _permit = permit;
            work()
        })
        .await
        .map_err(Error::internal)
    }

    /// Verifies against `stored`, or against the decoy when `stored` is None.
    /// The decoy never matches.
    pub async fn verify(&self, password: String, stored: Option<String>) -> Result<bool> {
        if password.len() > MAX_LENGTH {
            return Ok(false);
        }
        let permit = self.permit().await?;
        let known = stored.is_some();
        let stored = stored.unwrap_or_else(|| self.decoy.as_str().to_owned());
        let ok = tokio::task::spawn_blocking(move || {
            let _permit = permit;
            let hash = PasswordHash::new(&stored).map_err(Error::internal)?;
            // The stored hash carries its own parameters.
            Ok::<_, Error>(
                Argon2::default()
                    .verify_password(password.as_bytes(), &hash)
                    .is_ok(),
            )
        })
        .await
        .map_err(Error::internal)??;
        Ok(known && ok)
    }
}

/// Checks a new password against the length policy.
pub fn check_new(password: &str) -> Result<()> {
    if password.chars().count() < MIN_LENGTH {
        return Err(Error::bad_request(
            "password-too-short",
            format!("use at least {MIN_LENGTH} characters"),
        ));
    }
    if password.len() > MAX_LENGTH {
        return Err(Error::bad_request(
            "password-too-long",
            "password is too long",
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn round_trip_and_decoy() {
        let hasher = Hasher::for_tests();
        let hash = hasher.hash("correct horse battery".into()).await.unwrap();
        assert!(hash.starts_with("$argon2id$"));
        assert!(
            hasher
                .verify("correct horse battery".into(), Some(hash.clone()))
                .await
                .unwrap()
        );
        assert!(!hasher.verify("wrong".into(), Some(hash)).await.unwrap());
        assert!(!hasher.verify("anything".into(), None).await.unwrap());
    }

    #[tokio::test]
    async fn work_given_up_on_keeps_its_slot_until_it_ends() {
        let hasher = Hasher::with(Hasher::for_tests().params, 1);
        let (started_tx, started) = std::sync::mpsc::channel();
        let (finish, finish_rx) = std::sync::mpsc::channel::<()>();
        let (ended_tx, ended) = std::sync::mpsc::channel();
        let waiting = hasher.limited(move || {
            started_tx.send(()).unwrap();
            finish_rx.recv().unwrap();
            ended_tx.send(()).unwrap();
        });
        // The caller gives up once the work has started.
        let given_up = tokio::time::timeout(std::time::Duration::from_secs(5), async {
            tokio::select! {
                _ = waiting => unreachable!("the work is still blocked"),
                _ = tokio::task::spawn_blocking(move || started.recv().unwrap()) => {}
            }
        });
        given_up.await.unwrap();
        assert_eq!(hasher.permits.available_permits(), 0);
        finish.send(()).unwrap();
        tokio::task::spawn_blocking(move || ended.recv().unwrap())
            .await
            .unwrap();
        for _ in 0..100 {
            if hasher.permits.available_permits() == 1 {
                return;
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
        panic!("the slot never came back");
    }

    #[test]
    fn length_policy() {
        assert!(check_new("short").is_err());
        assert!(check_new("twelve chars").is_ok());
        assert!(check_new(&"x".repeat(MAX_LENGTH + 1)).is_err());
    }
}
