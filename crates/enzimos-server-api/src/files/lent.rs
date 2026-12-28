//! Open files of folders that a pool can need back at any time. Whoever
//! downloads one may have paused, so the file is closed without them.

use std::io;
use std::pin::Pin;
use std::sync::{Arc, Mutex, MutexGuard, TryLockError, Weak};
use std::task::{Context, Poll, Waker};

use serde_json::Value;
use tokio::io::{AsyncRead, AsyncSeek, AsyncWrite, ReadBuf};
use tokio_util::sync::CancellationToken;

struct Held<F> {
    file: Option<F>,
    waiting: Option<Waker>,
}

trait Slot: Send + Sync {
    /// False while something is being read. The disk may not answer, so
    /// nobody waits for that: the service asks again.
    fn close(&self) -> bool;
}

impl<F: Send> Slot for Mutex<Held<F>> {
    fn close(&self) -> bool {
        let mut held = match self.try_lock() {
            Ok(held) => held,
            Err(TryLockError::Poisoned(held)) => held.into_inner(),
            Err(TryLockError::WouldBlock) => return false,
        };
        held.file = None;
        if let Some(waiting) = held.waiting.take() {
            waiting.wake();
        }
        true
    }
}

type Open = (Vec<String>, Weak<dyn Slot>, CancellationToken);

static LENT: Mutex<Vec<Open>> = Mutex::new(Vec::new());

/// The system service is closing `path` or its pool has gone away.
pub(crate) fn closing(path: &str) {
    let mut all = LENT.lock().unwrap_or_else(|e| e.into_inner());
    all.retain(|(mounts, file, recalled)| {
        file.upgrade().is_some_and(|file| {
            if !mounts.iter().any(|m| m == path) {
                return true;
            }
            recalled.cancel();
            !file.close()
        })
    });
}

pub(super) struct Lent<F>(Arc<Mutex<Held<F>>>, CancellationToken);

impl<F: Send + 'static> Lent<F> {
    /// `details` are what the system service said about the file.
    pub(super) fn new(file: F, details: &Value) -> Self {
        let slot = Arc::new(Mutex::new(Held {
            file: Some(file),
            waiting: None,
        }));
        let mounts = details["mounts"].as_array().into_iter().flatten();
        let mounts: Vec<_> = mounts.filter_map(Value::as_str).map(Into::into).collect();
        let recalled = CancellationToken::new();
        if !mounts.is_empty() {
            let mut all = LENT.lock().unwrap_or_else(|e| e.into_inner());
            all.retain(|(_, file, _)| file.strong_count() > 0);
            let file: Arc<dyn Slot> = slot.clone();
            all.push((mounts, Arc::downgrade(&file), recalled.clone()));
        }
        Self(slot, recalled)
    }

    pub(super) fn recall(&self) -> CancellationToken {
        self.1.clone()
    }

    /// The file itself, for its last step.
    pub(super) fn finish(&self) -> io::Result<F> {
        self.slot().file.take().ok_or_else(closed)
    }

    fn slot(&self) -> MutexGuard<'_, Held<F>> {
        self.0.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn poll<T>(
        &self,
        cx: &mut Context<'_>,
        step: impl FnOnce(&mut F, &mut Context<'_>) -> Poll<io::Result<T>>,
    ) -> Poll<io::Result<T>> {
        if self.1.is_cancelled() {
            return Poll::Ready(Err(closed()));
        }
        let mut held = self.slot();
        let done = step(held.file.as_mut().ok_or_else(closed)?, cx);
        held.waiting = done.is_pending().then(|| cx.waker().clone());
        done
    }
}

fn closed() -> io::Error {
    io::Error::other("The folder was closed")
}

impl<F: io::Read + Send + 'static> io::Read for Lent<F> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if self.1.is_cancelled() {
            return Err(closed());
        }
        self.slot().file.as_mut().ok_or_else(closed)?.read(buf)
    }
}

impl<F: AsyncRead + Unpin + Send + 'static> AsyncRead for Lent<F> {
    fn poll_read(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        self.poll(cx, |file, cx| Pin::new(file).poll_read(cx, buf))
    }
}

impl<F: AsyncSeek + Unpin + Send + 'static> AsyncSeek for Lent<F> {
    fn start_seek(self: Pin<&mut Self>, position: io::SeekFrom) -> io::Result<()> {
        Pin::new(self.slot().file.as_mut().ok_or_else(closed)?).start_seek(position)
    }

    fn poll_complete(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<u64>> {
        self.poll(cx, |file, cx| Pin::new(file).poll_complete(cx))
    }
}

impl<F: AsyncWrite + Unpin + Send + 'static> AsyncWrite for Lent<F> {
    fn poll_write(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        data: &[u8],
    ) -> Poll<io::Result<usize>> {
        self.poll(cx, |file, cx| Pin::new(file).poll_write(cx, data))
    }
    fn poll_flush(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        self.poll(cx, |file, cx| Pin::new(file).poll_flush(cx))
    }
    fn poll_shutdown(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        self.poll_flush(cx)
    }
}

#[tokio::test]
async fn a_closing_folder_takes_back_its_open_files_only() {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let mut zero = tokio::fs::File::options();
    zero.read(true).write(true);
    let at = |path: &str| serde_json::json!({"mounts":[path, "/home"]});
    let mut other = Lent::new(zero.open("/dev/zero").await.unwrap(), &at("/lent-b"));
    let mut upload = Lent::new(zero.open("/dev/zero").await.unwrap(), &at("/lent-a"));
    let (stuck, _never) = tokio::io::duplex(1);
    let mut stuck = Lent::new(stuck, &at("/lent-a"));
    let waits = tokio::spawn(async move { stuck.read_u8().await });
    tokio::task::yield_now().await;
    let (mut left, right) = io::pipe().unwrap();
    let paused = Lent::new(right, &at("/lent-a"));
    closing("/lent-a");
    assert_eq!(io::Read::read(&mut left, &mut [0]).unwrap(), 0);
    assert!(paused.finish().is_err());
    assert!(waits.await.unwrap().is_err());
    assert!(upload.write_all(b"x").await.is_err());
    other.read_exact(&mut [0; 4]).await.unwrap();
}
