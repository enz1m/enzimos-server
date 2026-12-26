//! Read and validate the tar stream outside writer turns. Only owned, bounded
//! batches cross to the editor, including continuations of a large file.
use super::*;
use std::time::SystemTime;

// Reject an oversized inventory before starting a download. The editor
// independently enforces the same limits on actual entries and writes.
pub(crate) fn check_inventory(entries: usize) -> Result<(), &'static str> {
    if entries as u64 > MAX_ENTRIES {
        return Err(
            "Smart folder recovery supports up to 5,000,000 entries. Restore smaller folders separately.",
        );
    }
    Ok(())
}

pub(crate) fn check_space(dir: &OwnedFd, bytes: u64) -> Result<(), &'static str> {
    let v =
        rustix::fs::fstatvfs(dir).map_err(|_| "Could not check the free space in this folder.")?;
    if !fits(v.f_bavail.saturating_mul(v.f_frsize), bytes) {
        return Err(
            "Not enough space. Choose another folder or leave at least 64 MiB free after the restore.",
        );
    }
    Ok(())
}

pub(crate) type Sink<'a> = dyn FnMut(Batch) -> Result<(), Refusal> + Send + 'a;

pub(crate) enum Part {
    Directory(String),
    File(String, u64, SystemTime),
    Data(Vec<u8>),
    /// The date of a folder that has everything.
    Dated(String, SystemTime),
}

#[derive(Default)]
pub(crate) struct Batch {
    parts: Vec<Part>,
    bytes: usize,
}

impl Batch {
    pub(crate) fn remaining(&self) -> usize {
        MAX_PAYLOAD - self.bytes
    }

    pub(crate) fn push(&mut self, part: Part, sink: &mut Sink<'_>) -> Result<u64, Refusal> {
        if let Part::Data(data) = &part {
            if data.len() > self.remaining() {
                return Err(changed());
            }
            self.bytes += data.len();
        }
        self.parts.push(part);
        if self.parts.len() == BATCH || self.remaining() == 0 {
            self.flush(sink)
        } else {
            Ok(0)
        }
    }

    pub(crate) fn flush(&mut self, sink: &mut Sink<'_>) -> Result<u64, Refusal> {
        let bytes = self.bytes;
        if !self.parts.is_empty() {
            sink(std::mem::take(self))?;
        }
        Ok(bytes as u64)
    }
}

enum Action {
    Begin,
    Write(Batch),
    Publish,
}

#[derive(Default)]
struct Writer {
    root: Option<OwnedFd>,
    pending: Option<(File, u64, SystemTime)>,
}

impl Writer {
    fn apply(&mut self, tree: &mut Stage, job: &Job, batch: Batch) -> Result<(), Refusal> {
        let stage = tree.stage.as_ref().ok_or_else(changed)?;
        let log = tree.log.as_mut().ok_or_else(changed)?;
        if self.root.is_none() {
            self.root = Some(create_dir(stage, "item", 0o770, log)?);
        }
        let root = self.root.as_ref().ok_or_else(changed)?;
        for part in batch.parts {
            job.check()?;
            match part {
                Part::Data(data) => {
                    let (file, left, _) = self.pending.as_mut().ok_or_else(changed)?;
                    *left = left.checked_sub(data.len() as u64).ok_or_else(changed)?;
                    job.chunk(root, data.len() as u64)?;
                    file.write_all(&data).map_err(io)?;
                }
                Part::Dated(path, date) => {
                    let folder = File::from(open_beneath(root, &path, DIR, 0)?);
                    folder.set_modified(date).map_err(io)?;
                }
                Part::Directory(ref path) | Part::File(ref path, ..) => {
                    if self.pending.is_some()
                        || path.starts_with('/')
                        || path.split('/').any(|p| p.starts_with(UPLOAD_PREFIX))
                        || path.split('/').count() > 128
                    {
                        return Err(refuse("request-invalid", "Invalid restore path"));
                    }
                    let (parent, name) = parent_and_name(path)?;
                    let out = open_beneath(root, &parent, DIR, 0)?;
                    if let Part::File(_, size, date) = part {
                        job.admit(&out, size)?;
                        let fd = cleanup::create(log, &out, &name, false, 0o660)?;
                        self.pending = Some((fd.into(), size, date));
                    } else {
                        job.admit(&out, 0)?;
                        create_dir(&out, &name, 0o770, log)?;
                    }
                    nix::unistd::fsync(&out).map_err(errno)?;
                }
            }
            if let Some((file, 0, date)) = &self.pending {
                file.set_modified(*date).map_err(io)?;
                file.sync_all().map_err(io)?;
                self.pending = None;
            }
        }
        if let Some((file, ..)) = &self.pending {
            file.sync_all().map_err(io)?;
        }
        Ok(())
    }

    fn publish(&self, tree: &Stage, name: &str, job: &Job) -> Result<(), Refusal> {
        if self.pending.is_some() {
            return Err(changed());
        }
        nix::unistd::fsync(self.root.as_ref().ok_or_else(changed)?).map_err(errno)?;
        tree.publish(name, job)
    }
}

impl smart_file::Target<'_> {
    pub(crate) fn restore_folder<E>(
        &self,
        download: impl FnOnce(&mut Sink<'_>) -> Result<(), E>,
    ) -> Result<Result<(), E>, Refusal> {
        valid_name(self.relative)?;
        let root = open_root(self.root)?;
        if self.relative.starts_with(UPLOAD_PREFIX)
            || !matches!(stat_at(&root, self.relative), Err(Refusal("not-found", _)))
        {
            return Err(refuse("request-invalid", "Choose a new folder name"));
        }
        let mut tree = Stage::new(String::new(), root)?;
        let mut journal = tree.journal(self, &StateFiles::system())?;
        let job = Job {
            cancelled: self.cancelled.clone(),
            ..Job::default()
        };
        let mut writer = Writer::default();
        let result = self.editor(
            move |root, action| {
                job.check()?;
                let created = tree.prepare(&root)?;
                match action {
                    Action::Begin => return Ok(created),
                    Action::Write(batch) => writer.apply(&mut tree, &job, batch)?,
                    Action::Publish => writer.publish(&tree, self.relative, &job)?,
                }
                Ok(None)
            },
            |turn| {
                journal.created(turn(Action::Begin)?.ok_or_else(changed)?)?;
                // Create the top directory even for an empty snapshot.
                turn(Action::Write(Batch::default()))?;
                if let Err(e) = download(&mut |batch| turn(Action::Write(batch)).map(drop)) {
                    return Ok(Err(e));
                }
                turn(Action::Publish)?;
                Ok(Ok(()))
            },
        );
        journal.finish(matches!(result, Ok(Ok(()))));
        result
    }
}

#[cfg(test)]
mod tests {
    use super::super::tests::directory;
    use super::*;
    use std::fs;

    #[test]
    fn preflight_uses_the_same_limits_as_the_writer() {
        assert!(check_inventory(MAX_ENTRIES as usize).is_ok());
        assert!(check_inventory(MAX_ENTRIES as usize + 1).is_err());
        let large = 65u64 << 30;
        assert!(fits(large + RESERVE, large));
        assert!(!fits(large + RESERVE - 1, large));
        assert!(!fits(u64::MAX, u64::MAX));
    }

    #[test]
    fn streams_across_turns_and_publishes_only_when_complete() {
        let (dest, live) = directory();
        let mut tree = Stage::new(String::new(), live.try_clone().unwrap()).unwrap();
        tree.log = Some(tempfile::tempfile().unwrap());
        tree.prepare(&live).unwrap().unwrap();
        let mut writer = Writer::default();
        let mut batch = Batch::default();
        let job = Job::default();
        let target = dest.path().join("album");
        let mut turns = 0;
        {
            let mut sink = |data: Batch| {
                assert!(!target.exists());
                assert!(data.parts.len() <= BATCH && data.bytes <= MAX_PAYLOAD);
                turns += 1;
                assert_eq!(tree.prepare(&live)?, None);
                writer.apply(&mut tree, &job, data)
            };
            batch
                .push(Part::Directory("nested".into()), &mut sink)
                .unwrap();
            for i in 0..25 {
                batch
                    .push(
                        Part::File(format!("nested/{i}"), 0, SystemTime::now()),
                        &mut sink,
                    )
                    .unwrap();
            }
            batch
                .push(
                    Part::File("movie".into(), MAX_PAYLOAD as u64 + 1, SystemTime::now()),
                    &mut sink,
                )
                .unwrap();
            batch
                .push(Part::Data(vec![9; MAX_PAYLOAD]), &mut sink)
                .unwrap();
        }
        assert!(turns >= 4);
        assert!(writer.publish(&tree, "album", &job).is_err());
        batch.push(Part::Data(vec![8]), &mut |_| panic!()).unwrap();
        writer.apply(&mut tree, &job, batch).unwrap();
        job.cancelled.store(true, Relaxed);
        assert!(writer.publish(&tree, "album", &job).is_err());
        assert!(!target.exists());
        job.cancelled.store(false, Relaxed);
        fs::create_dir(&target).unwrap();
        assert!(writer.publish(&tree, "album", &job).is_err());
        fs::remove_dir(&target).unwrap();
        writer.publish(&tree, "album", &job).unwrap();
        assert_eq!(fs::read_dir(target.join("nested")).unwrap().count(), 25);
        let movie = fs::read(target.join("movie")).unwrap();
        assert_eq!(movie.len(), MAX_PAYLOAD + 1);
        assert_eq!(&movie[MAX_PAYLOAD - 1..], &[9, 8]);
        assert!(!dest.path().join(tree.temp).exists());
    }
}
