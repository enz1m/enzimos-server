//! Disks that stop answering hold up only the requests for the folders on them.

use std::sync::atomic::AtomicU64;
use std::sync::{Arc, Condvar, LazyLock, mpsc};
use std::time::Instant;

use super::*;

/// Sleeping disks need this long to start.
const PATIENCE: Duration = Duration::from_secs(15);
/// The list of shares doesn't wait for them.
const GLANCE: Duration = Duration::from_millis(500);

/// Work that reads from one home of a pool. It can hang there for good.
#[derive(Default)]
pub(super) struct Asked {
    home: String,
    patience: Duration,
    last: AtomicU64,
}

/// More requests at once wait for one of these to end. Each has its own threads.
const READERS: usize = 8;

static ENDED: Condvar = Condvar::new();
static ASKED: Mutex<Vec<Arc<Asked>>> = Mutex::new(Vec::new());

fn asked() -> std::sync::MutexGuard<'static, Vec<Arc<Asked>>> {
    ASKED.lock().unwrap_or_else(|e| e.into_inner())
}

fn now() -> u64 {
    static START: LazyLock<Instant> = LazyLock::new(Instant::now);
    START.elapsed().as_millis() as u64
}

impl Asked {
    /// The disks answered. A long list isn't a hanging one.
    pub(super) fn step(&self) {
        self.last.store(now(), Relaxed);
    }

    fn left(&self, patience: Duration) -> Duration {
        let silent = now().saturating_sub(self.last.load(Relaxed));
        patience.saturating_sub(Duration::from_millis(silent))
    }
}

/// A place among those that read from a home. It is free again once the reader has ended, which
/// can be long after everyone has stopped waiting for it.
struct Working(Arc<Asked>);

impl Drop for Working {
    fn drop(&mut self) {
        asked().retain(|a| !Arc::ptr_eq(a, &self.0));
        ENDED.notify_all();
    }
}

fn take(home: &str, patience: Duration, most: usize) -> Option<Working> {
    let mut asked = asked();
    let same = |a: &&Arc<Asked>| a.home == home && a.patience == patience;
    if asked.iter().filter(same).count() >= most {
        return None;
    }
    let mine = Arc::new(Asked {
        home: home.to_owned(),
        patience,
        last: AtomicU64::new(now()),
    });
    asked.push(mine.clone());
    Some(Working(mine))
}

/// Until a place may be free, or it is time to look again.
fn pause() {
    let _ = ENDED.wait_timeout(asked(), Duration::from_millis(20));
}

type Answer<T> = mpsc::Receiver<Result<T, Refusal>>;

fn begin<T: Send + 'static>(
    working: Working,
    work: impl FnOnce(Arc<Asked>) -> Result<T, Refusal> + Send + 'static,
) -> Result<Answer<T>, Refusal> {
    let (done, answer) = mpsc::sync_channel(1);
    std::thread::Builder::new()
        .name("file-reader".into())
        .spawn(move || {
            let result = work(working.0.clone());
            drop(working);
            let _ = done.send(result);
        })
        .map_err(io)?;
    Ok(answer)
}

fn home(share: &Visible) -> Option<&str> {
    share.history.as_ref().map(|(_, f)| f.area.as_str())
}

/// Refuses what would only wait for the same disks as well.
pub(super) fn require(share: &Visible) -> Result<(), Refusal> {
    home(share).map_or(Ok(()), answers)
}

fn answers(home: &str) -> Result<(), Refusal> {
    if asked()
        .iter()
        .any(|a| a.home == home && a.left(PATIENCE).is_zero())
    {
        return Err(silent());
    }
    Ok(())
}

fn silent() -> Refusal {
    refuse(
        "pool-not-answering",
        "The disks of this folder don't answer right now. It opens again once they do.",
    )
}

/// Does this work, or gives up on it once its disks have been silent for too long.
pub(super) fn wait<T: Send + 'static>(
    share: &Visible,
    work: impl FnOnce(Arc<Asked>) -> Result<T, Refusal> + Send + 'static,
) -> Result<T, Refusal> {
    match home(share) {
        Some(home) => read(home, work),
        None => work(Arc::default()),
    }
}

fn read<T: Send + 'static>(
    home: &str,
    work: impl FnOnce(Arc<Asked>) -> Result<T, Refusal> + Send + 'static,
) -> Result<T, Refusal> {
    let working = loop {
        answers(home)?;
        if let Some(working) = take(home, PATIENCE, READERS) {
            break working;
        }
        // Waiting makes sense only while the others get on.
        let gets_on = |a: &Arc<Asked>| a.home == home && !a.left(GLANCE).is_zero();
        if !asked().iter().any(gets_on) {
            return Err(silent());
        }
        pause();
    };
    let mine = working.0.clone();
    let answer = begin(working, work)?;
    loop {
        let left = mine.left(PATIENCE);
        match answer.recv_timeout(left) {
            Ok(result) => return result,
            Err(mpsc::RecvTimeoutError::Timeout) if left.is_zero() => return Err(silent()),
            Err(mpsc::RecvTimeoutError::Timeout) => {}
            Err(_) => return Err(refuse("internal", "reader stopped")),
        }
    }
}

/// The shares that are really there, and whether their disks are silent.
pub(super) fn glance(shares: Vec<Visible>) -> Vec<(Visible, bool)> {
    look(shares, home, |share| {
        let folder = share.history.as_ref().map(|(_, f)| f);
        folder.is_none_or(|f| readiness::holds(&share.path, f))
    })
}

/// Asks each home once for all of its shares, and only one request at a time does so.
fn look<S: Clone + Send + Sync + 'static>(
    shares: Vec<S>,
    home: impl Fn(&S) -> Option<&str>,
    there: impl Fn(&S) -> bool + Copy + Send + Sync + 'static,
) -> Vec<(S, bool)> {
    let until = Instant::now() + GLANCE;
    let mut known: Vec<_> = { shares.iter() }
        .map(|share| home(share).is_none().then_some(true))
        .collect();
    let mut homes = std::collections::BTreeMap::<String, Vec<(usize, S)>>::new();
    for (i, share) in shares.iter().enumerate() {
        if let Some(home) = home(share) {
            let group = homes.entry(home.to_owned()).or_default();
            group.push((i, share.clone()));
        }
    }
    let mut answers = Vec::new();
    loop {
        homes.retain(|home, group| {
            // Homes that are silent already aren't asked again.
            let hangs = |a: &Arc<Asked>| a.home == *home && a.left(a.patience).is_zero();
            if asked().iter().any(hangs) {
                return false;
            }
            let Some(working) = take(home, GLANCE, 1) else {
                return true;
            };
            let group = std::mem::take(group);
            answers.extend(begin(working, move |_| {
                together(&group, 1, |(i, share)| Ok(Some((*i, there(share)))))
            }));
            false
        });
        if homes.is_empty() || Instant::now() >= until {
            break;
        }
        pause();
    }
    for answer in answers {
        let left = until.saturating_duration_since(Instant::now());
        for (i, there) in answer.recv_timeout(left).into_iter().flatten().flatten() {
            known[i] = Some(there);
        }
    }
    { shares.into_iter().zip(known) }
        .filter(|(_, there)| *there != Some(false))
        .map(|(share, there)| (share, there.is_none()))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn silent_disks_take_few_readers_and_hold_up_nobody_else() {
        static ASKS: AtomicU64 = AtomicU64::new(0);
        static DISK: Mutex<()> = Mutex::new(());
        let disk = DISK.lock().unwrap();
        fn hang() {
            ASKS.fetch_add(1, Relaxed);
            drop(DISK.lock());
        }
        let glance = || {
            let shares = vec!["silent", "fine", "replaced"];
            look(
                shares,
                |s| Some(s),
                |s| {
                    if *s == "silent" {
                        hang();
                    }
                    *s != "replaced"
                },
            )
        };
        let shown = [("silent", true), ("fine", false)];
        let start = Instant::now();
        std::thread::scope(|scope| {
            for _ in 0..10 {
                scope.spawn(|| assert_eq!(glance(), shown));
            }
        });
        assert_eq!(ASKS.swap(0, Relaxed), 1);

        let (done, refused) = mpsc::channel();
        for _ in 0..READERS + 4 {
            let done = done.clone();
            std::thread::spawn(move || {
                let read = read("silent", |_| {
                    hang();
                    Ok(())
                });
                let _ = done.send(read.map_err(|e| e.0));
            });
        }
        for _ in 0..4 {
            assert_eq!(refused.recv().unwrap(), Err("pool-not-answering"));
        }
        assert_eq!(ASKS.load(Relaxed), READERS as u64);
        assert_eq!(read("fine", |_| Ok(1)).unwrap(), 1);
        assert_eq!(glance(), shown);
        assert!(start.elapsed() < PATIENCE);

        drop(disk);
        for _ in 0..READERS {
            assert_eq!(refused.recv().unwrap(), Ok(()));
        }
        let until = Instant::now() + PATIENCE;
        while glance() != [("silent", false), ("fine", false)] {
            assert!(Instant::now() < until);
        }
    }
}
