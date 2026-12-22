//! Ties a transfer to the sign-in that started it.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use axum::body::Bytes;
use futures_util::{Stream, StreamExt};
use tokio::sync::broadcast::error::RecvError;
use tokio_util::sync::CancellationToken;

use super::{SignedIn, session_is_active};
use crate::dashboard::Update;
use crate::error::{Error, Result};
use crate::{AppState, store};

const RENEW: Duration = Duration::from_secs(60);

/// Watches a session while a transfer runs and keeps it from going idle as
/// long as bytes flow. Dropping the lease stops the watch.
pub(crate) struct Lease {
    state: AppState,
    token_hash: [u8; 32],
    cookie_session: bool,
    ended: CancellationToken,
    flowed: Arc<AtomicBool>,
    watch: tokio::task::AbortHandle,
}

impl Drop for Lease {
    fn drop(&mut self) {
        self.watch.abort();
    }
}

impl Lease {
    pub fn new(state: &AppState, who: &SignedIn) -> Arc<Self> {
        let token_hash = who.token_hash;
        let cookie_session = !who.csrf_token.is_empty();
        let ended = CancellationToken::new();
        let flowed = Arc::new(AtomicBool::new(false));
        let mut live = state.updates.subscribe();
        let watch = tokio::spawn({
            let (state, ended, flowed) = (state.clone(), ended.clone(), flowed.clone());
            async move {
                let mut renew = tokio::time::interval(RENEW);
                loop {
                    let renewing = tokio::select! {
                        _ = renew.tick() => true,
                        update = live.recv() => match update {
                            Ok(Update::SessionEnded) | Err(RecvError::Lagged(_)) => false,
                            Ok(_) => continue,
                            Err(RecvError::Closed) => break,
                        },
                    };
                    if !session_is_active(&state, token_hash, cookie_session).await {
                        ended.cancel();
                        break;
                    }
                    if renewing && cookie_session && flowed.swap(false, Ordering::Relaxed) {
                        let now = state.now();
                        let _ = state
                            .store
                            .run(move |conn| store::touch_session(conn, &token_hash, now))
                            .await;
                    }
                }
            }
        })
        .abort_handle();
        Arc::new(Self {
            state: state.clone(),
            token_hash,
            cookie_session,
            ended,
            flowed,
            watch,
        })
    }

    pub fn ended(&self) -> bool {
        self.ended.is_cancelled()
    }

    /// Notes that bytes moved.
    pub fn flowed(&self) {
        self.flowed.store(true, Ordering::Relaxed);
    }

    /// Refuses when the session has ended, for the last step of an upload.
    pub async fn check(&self) -> Result<()> {
        if self.ended()
            || !session_is_active(&self.state, self.token_hash, self.cookie_session).await
        {
            return Err(Error::unauthorized());
        }
        Ok(())
    }

    /// Passes `chunks` through until the session ends, then fails.
    pub fn stream<S, E>(self: Arc<Self>, chunks: S) -> impl Stream<Item = std::io::Result<Bytes>>
    where
        S: Stream<Item = std::result::Result<Bytes, E>>,
        E: Into<Box<dyn std::error::Error + Send + Sync>>,
    {
        let lease = self.clone();
        chunks
            .map(move |chunk| {
                lease.flowed();
                chunk.map_err(std::io::Error::other)
            })
            .take_until(self.ended.clone().cancelled_owned())
            .chain(
                futures_util::stream::once(async move {
                    self.ended().then(|| {
                        Err(std::io::Error::new(
                            std::io::ErrorKind::PermissionDenied,
                            "Session ended",
                        ))
                    })
                })
                .filter_map(std::future::ready),
            )
    }
}
