//! Two fixed-size slots, a checksummed 4 KiB header and a bounded JSON
//! body. All physical transfers are aligned, including the last body block.
use super::records::{Layout, MAX_BODY, Member, Revision, VERSION, decode, digest, encode};
use super::{Result, invalid, require, unavailable};
use crate::storage::erase;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};
use std::fs::File;
use std::os::unix::fs::{FileExt, FileTypeExt, MetadataExt};
use std::sync::Mutex;
use std::time::{Duration, Instant};

const BLOCK: usize = 4096;
const OFFSETS: [u64; 2] = [1 << 20, 17 << 20];
const SLOT_BYTES: u64 = 16 << 20;
const MAGIC: &[u8; 8] = b"ENZREC03";
const CHECK: usize = BLOCK - 32;
#[repr(align(4096))]
pub(super) struct Block([u8; BLOCK]);

/// A hard disk needs about one rotation per direct transfer, whatever its
/// size, so whole slots go in large pieces.
const WINDOW: usize = 1 << 20;
/// Direct I/O needs an aligned buffer.
struct Window(Vec<u8>, usize);

impl Window {
    fn new() -> Self {
        let bytes = vec![0; WINDOW + BLOCK];
        let start = bytes.as_ptr().align_offset(BLOCK);
        Self(bytes, start)
    }
    fn bytes(&mut self) -> &mut [u8] {
        &mut self.0[self.1..self.1 + WINDOW]
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Header {
    pub revision: Revision,
    pub disk: Member,
    pub decided: bool,
    pub length: u32,
}

impl Header {
    fn block(&self) -> Result<Block> {
        let mut b = Block([0; BLOCK]);
        let raw = encode(self)?;
        require(raw.len() <= CHECK - 12, "oversized header")?;
        b.0[..8].copy_from_slice(MAGIC);
        b.0[8..12].copy_from_slice(&(raw.len() as u32).to_le_bytes());
        b.0[12..12 + raw.len()].copy_from_slice(&raw);
        let sum = Sha256::digest(&b.0[..CHECK]);
        b.0[CHECK..].copy_from_slice(&sum);
        Ok(b)
    }
}

static EMPTY: Mutex<BTreeSet<(String, String, usize)>> = Mutex::new(BTreeSet::new());

/// Slots that were read to their end and held nothing.
fn empty_slots() -> std::sync::MutexGuard<'static, BTreeSet<(String, String, usize)>> {
    EMPTY.lock().unwrap_or_else(|e| e.into_inner())
}

pub(super) enum Slot {
    Empty,
    Corrupt(Option<Box<Header>>),
    Valid(Box<Header>),
}

pub(super) fn read_block(file: &File, offset: u64) -> Result<Block> {
    let mut b = Block([0; BLOCK]);
    file.read_exact_at(&mut b.0, offset).map_err(unavailable)?;
    Ok(b)
}

/// The last commit in the Btrfs superblock of this volume: its number and the
/// place of its root.
pub(super) fn commit(file: &File, volume: u64, fs_uuid: &str) -> Result<(u64, u64)> {
    let b = read_block(file, volume + (64 << 10))?.0;
    let id: String = data_encoding::HEXLOWER.encode(&b[0x20..0x30]);
    require(
        &b[0x40..0x48] == b"_BHRfS_M" && id == fs_uuid.replace('-', ""),
        "a volume holds another file system",
    )?;
    let field = |at: usize| -> Result<u64> {
        Ok(u64::from_le_bytes(
            b[at..at + 8].try_into().map_err(invalid)?,
        ))
    };
    Ok((field(0x48)?, field(0x50)?))
}

fn read_body(file: &File, index: usize, h: &Header) -> Result<Vec<u8>> {
    let n = h.length as usize;
    require((1..=MAX_BODY).contains(&n), "invalid body length")?;
    // Direct I/O needs an aligned buffer. One transfer matters on a busy
    // disk, where every request waits its turn.
    let len = n.next_multiple_of(BLOCK);
    let mut bytes = vec![0; len + BLOCK];
    let start = bytes.as_ptr().align_offset(BLOCK);
    file.read_exact_at(
        &mut bytes[start..start + len],
        OFFSETS[index] + BLOCK as u64,
    )
    .map_err(unavailable)?;
    Ok(bytes[start..start + n].to_vec())
}

fn header_text(b: &Block) -> Result<&[u8]> {
    require(&b.0[..8] == MAGIC, "unknown record magic")?;
    let n = u32::from_le_bytes(b.0[8..12].try_into().map_err(invalid)?) as usize;
    require(
        n <= CHECK - 12 && b.0[12 + n..CHECK].iter().all(|v| *v == 0),
        "invalid header length or padding",
    )?;
    Ok(&b.0[12..12 + n])
}

/// What a slot says before its disk is known to this server.
pub(super) enum Claim {
    Nothing,
    /// Written by a newer version, for this pool if that can be told.
    Newer(Option<String>),
    Record {
        header: Box<Header>,
        /// None if the body is damaged.
        layout: Option<Box<Layout>>,
    },
}

/// Reads a slot of any records partition. The disk it names still has to be
/// compared with the real one.
pub(super) fn claim(file: &File, index: usize) -> Result<Claim> {
    let b = read_block(file, OFFSETS[index])?;
    if b.0[..6] == MAGIC[..6] && b.0[..8] > MAGIC[..] {
        return Ok(Claim::Newer(None));
    }
    if &b.0[..8] != MAGIC || Sha256::digest(&b.0[..CHECK])[..] != b.0[CHECK..] {
        return Ok(Claim::Nothing);
    }
    let text = header_text(&b)?;
    let any: serde_json::Value = serde_json::from_slice(text).map_err(invalid)?;
    let revision = &any["revision"];
    if revision["min_reader"]
        .as_u64()
        .is_some_and(|v| v > VERSION.into())
    {
        let pool = revision["pool"].as_str();
        return Ok(Claim::Newer(
            pool.filter(|id| crate::operation::valid_id(id))
                .map(str::to_owned),
        ));
    }
    let header: Header = decode(text)?;
    header.revision.validate()?;
    header.disk.validate()?;
    let bytes = read_body(file, index, &header)?;
    let layout = if digest(&bytes) == header.revision.digest {
        let layout: Layout = match decode(&bytes) {
            Err(e) if e.0 == "pool-newer" => return Ok(Claim::Newer(Some(header.revision.pool))),
            other => other?,
        };
        layout.validate(&header.revision.installation)?;
        require(
            layout.members.contains(&header.disk),
            "record omits its own member",
        )?;
        Some(Box::new(layout))
    } else {
        None
    };
    Ok(Claim::Record {
        header: Box::new(header),
        layout,
    })
}

/// The pool can't record anything while one of its disks refuses writes. Asked
/// before something is closed that only a new record would open again.
pub(super) fn records_take_writes(layout: &Layout) -> Result<()> {
    layout.members.iter().try_for_each(records_take_write)
}

pub(super) fn records_take_write(m: &Member) -> Result<()> {
    let m = m.clone();
    in_time(&m.records_guid.clone(), AWAKE, || {
        RecordDisk::open(m)?.takes_writes()
    })
    .unwrap_or_else(|| Err(unavailable("a disk of the pool does not answer")))
}

/// A disk that sleeps needs a while to start.
pub(super) const AWAKE: Duration = Duration::from_millis(if cfg!(test) { 200 } else { 20_000 });
/// While every save of the server waits for the answer.
pub(super) const PROMPT: Duration = Duration::from_secs(3);

/// What is being asked, and since when.
static ASKED: Mutex<BTreeMap<String, Instant>> = Mutex::new(BTreeMap::new());

fn asked() -> std::sync::MutexGuard<'static, BTreeMap<String, Instant>> {
    ASKED.lock().unwrap_or_else(|e| e.into_inner())
}

struct Asking(String);

impl Drop for Asking {
    fn drop(&mut self) {
        asked().remove(&self.0);
    }
}

/// Gives a late check until `patience` after its start to end. Not for anyone
/// who holds the store.
pub(super) fn ends(key: &str, patience: Duration) -> bool {
    loop {
        match asked().get(key) {
            None => return true,
            Some(since) if since.elapsed() >= patience => return false,
            Some(_) => {}
        }
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// Whether something asked with `in_time` has no answer yet.
pub(super) fn unanswered(key: &str) -> bool {
    asked().contains_key(key)
}

/// Asks a disk while others wait for the store. One that hangs gives None, and
/// it isn't asked again before it has answered. Whoever has more patience than
/// has passed since then waits for the rest of it.
pub(super) fn in_time<T: Send + 'static>(
    disk: &str,
    patience: Duration,
    ask: impl FnOnce() -> T + Send + 'static,
) -> Option<T> {
    let asking = loop {
        let mut all = asked();
        match all.get(disk) {
            None => {
                all.insert(disk.to_owned(), Instant::now());
                break Asking(disk.to_owned());
            }
            Some(since) if since.elapsed() >= patience => return None,
            Some(_) => {}
        }
        drop(all);
        std::thread::sleep(Duration::from_millis(20));
    };
    let (tell, answer) = std::sync::mpsc::channel();
    let task = move || {
        let found = ask();
        drop(asking);
        let _ = tell.send(found);
    };
    std::thread::Builder::new().spawn(task).ok()?;
    answer.recv_timeout(patience).ok()
}

/// A held, directly accessed records partition. Only locally selected
/// identities and those the owner confirmed for an import enter this path.
pub struct RecordDisk {
    pub(super) member: Member,
    file: File,
    /// Reads that take longer fail with `slow`.
    patience: Option<Duration>,
    /// Nobody else can change the records meanwhile.
    exclusive: bool,
}

impl Member {
    pub(super) fn original_parent(&self) -> bool {
        let records = format!("/dev/disk/by-partuuid/{}", self.records_guid);
        erase::verify_partition(&records, &self.disk.by_id, 1).is_ok()
    }

    /// Whether the records are on the very disk that is on record.
    pub(super) fn on_recorded_disk(&self) -> bool {
        !self.disk.serial.is_empty()
            && self.original_parent()
            && erase::records_parent(&self.records_guid).is_ok_and(|now| {
                (now.id, now.serial, now.size_bytes)
                    == (
                        self.disk.id.clone(),
                        self.disk.serial.clone(),
                        self.disk.size_bytes,
                    )
            })
    }

    pub(super) fn connected_disk(
        &self,
    ) -> Result<std::borrow::Cow<'_, crate::storage::pools::PlannedDisk>> {
        if self.original_parent() {
            return Ok(std::borrow::Cow::Borrowed(&self.disk));
        }
        let disk = erase::records_parent(&self.records_guid)?;
        require(
            disk.size_bytes == self.disk.size_bytes,
            "pool disk size changed",
        )?;
        Ok(std::borrow::Cow::Owned(disk))
    }
}

impl RecordDisk {
    pub fn open(member: Member) -> Result<Self> {
        Self::access(member, true, true)
    }

    pub(super) fn preview(member: Member) -> Result<Self> {
        Self::access(member, false, true)
    }

    /// For reads that keep the storage of all pools waiting.
    pub(super) fn in_time(
        member: Member,
        patience: Option<Duration>,
        writable: bool,
        exclusive: bool,
    ) -> Result<Self> {
        let Some(patience) = patience else {
            return Self::access(member, writable, exclusive);
        };
        let dev = std::fs::canonicalize(&member.connected_disk()?.by_id).unwrap_or_default();
        let name = dev.file_name().unwrap_or_default().to_string_lossy();
        if crate::storage::silent::is(&name) {
            return Err(super::parity::slow());
        }
        let guid = member.records_guid.clone();
        let disk = in_time(&guid, patience, move || {
            Self::access(member, writable, exclusive)
        });
        Ok(Self {
            patience: Some(patience),
            ..disk.unwrap_or_else(|| Err(super::parity::slow()))?
        })
    }

    fn ask<T: Send + 'static>(
        &self,
        patience: Duration,
        read: impl FnOnce(Self) -> Result<T> + Send + 'static,
    ) -> Result<T> {
        // The thread is left behind with it if the disk doesn't answer.
        let disk = Self {
            member: self.member.clone(),
            file: self.file.try_clone().map_err(unavailable)?,
            patience: None,
            exclusive: self.exclusive,
        };
        in_time(&self.member.records_guid, patience, move || read(disk))
            .unwrap_or_else(|| Err(super::parity::slow()))
    }

    fn access(member: Member, writable: bool, exclusive: bool) -> Result<Self> {
        member.validate()?;
        let connected = member.connected_disk()?;
        let moved = matches!(connected, std::borrow::Cow::Owned(_));
        if moved {
            super::activation::check_inventory(std::slice::from_ref(&member))?;
        }
        let file = erase::records_partition(
            &connected,
            &member.records_guid,
            &member.data_guid,
            member.luks.is_some(),
            writable,
            exclusive,
        )?;
        let disk = Self {
            member,
            file,
            patience: None,
            exclusive,
        };
        // A newly provisioned disk can be blank only at its confirmed location.
        if moved {
            require(
                matches!(disk.slot(0)?, Slot::Valid(_)) || matches!(disk.slot(1)?, Slot::Valid(_)),
                "no matching pool record on the moved disk",
            )?;
        }
        Ok(disk)
    }

    #[cfg(test)]
    pub(super) fn fixture(member: Member, file: File) -> Self {
        Self {
            member,
            file,
            patience: None,
            exclusive: true,
        }
    }

    fn read_block(&self, offset: u64) -> Result<Block> {
        read_block(&self.file, offset)
    }

    pub(super) fn body(&self, index: usize, h: &Header) -> Result<Vec<u8>> {
        if let Some(patience) = self.patience {
            let h = h.clone();
            return self.ask(patience, move |disk| disk.body(index, &h));
        }
        read_body(&self.file, index, h)
    }

    /// Changes whenever the disk is connected again or partitioned anew. None
    /// if that can't be told.
    pub(super) fn connection(&self) -> Option<(String, String)> {
        let meta = self.file.metadata().ok()?;
        if !meta.file_type().is_block_device() {
            return None;
        }
        let (major, minor) = (
            rustix::fs::major(meta.rdev()),
            rustix::fs::minor(meta.rdev()),
        );
        let path = format!("/sys/dev/block/{major}:{minor}/../diskseq");
        Some((
            self.member.records_guid.clone(),
            std::fs::read_to_string(path).ok()?,
        ))
    }

    /// Reading a whole slot takes long on a slow or busy disk, and records are
    /// read all the time. Only this service writes here.
    fn empty(&self, index: usize) -> Result<bool> {
        let seen = self.connection().map(|(guid, seq)| (guid, seq, index));
        if seen.as_ref().is_some_and(|s| empty_slots().contains(s)) {
            return Ok(true);
        }
        let empty = self.zero_range(OFFSETS[index], SLOT_BYTES)?;
        // Without the claim it may have been written to in the meantime.
        if empty && self.exclusive {
            empty_slots().extend(seen);
        }
        Ok(empty)
    }

    pub(super) fn slot(&self, index: usize) -> Result<Slot> {
        if let Some(patience) = self.patience {
            return self.ask(patience, move |disk| disk.slot(index));
        }
        let b = self.read_block(OFFSETS[index])?;
        if b.0.iter().all(|v| *v == 0) {
            // A zeroed prefix is not proof of an empty slot. Look for
            // remnants anywhere, including beyond a shorter replacement.
            return Ok(if self.empty(index)? {
                Slot::Empty
            } else {
                Slot::Corrupt(None)
            });
        }
        if Sha256::digest(&b.0[..CHECK])[..] != b.0[CHECK..] {
            return Ok(Slot::Corrupt(None));
        }
        let h: Header = decode(header_text(&b)?)?;
        h.revision.validate()?;
        require(h.disk == self.member, "record belongs to another disk")?;
        let bytes = self.body(index, &h)?;
        if digest(&bytes) != h.revision.digest {
            return Ok(Slot::Corrupt(Some(Box::new(h))));
        }
        let layout: Layout = decode(&bytes)?;
        layout.validate(&h.revision.installation)?;
        require(
            layout.members.contains(&self.member),
            "record omits its own member",
        )?;
        Ok(Slot::Valid(Box::new(h)))
    }

    pub(super) fn clear_slot(&self, index: usize) -> Result<()> {
        let start = OFFSETS[index];
        let mut zero = Window::new();
        for offset in (start..start + SLOT_BYTES).step_by(WINDOW) {
            self.file
                .write_all_at(zero.bytes(), offset)
                .map_err(unavailable)?;
        }
        self.file.sync_data().map_err(unavailable)?;
        require(
            matches!(self.slot(index)?, Slot::Empty),
            "slot erasure verification failed",
        )
    }

    // Before the first header, an interrupted body can be proved by an
    // exact prefix of a prepared peer followed by untouched blank space.
    pub(super) fn partial_prepare(&self, index: usize, body: &[u8]) -> Result<bool> {
        if let Some(patience) = self.patience {
            let body = body.to_vec();
            return self.ask(patience, move |disk| disk.partial_prepare(index, &body));
        }
        if body.len() <= BLOCK || self.read_block(OFFSETS[index])?.0 != [0; BLOCK] {
            return Ok(false);
        }
        let mut offset = OFFSETS[index] + BLOCK as u64;
        for (i, chunk) in body.chunks(BLOCK).enumerate() {
            let block = self.read_block(offset)?;
            if block.0 == [0; BLOCK] {
                return if i == 0 {
                    Ok(false)
                } else {
                    self.zero_range(offset, OFFSETS[index] + SLOT_BYTES - offset)
                };
            }
            if block.0[..chunk.len()] != *chunk {
                return Ok(false);
            }
            offset += BLOCK as u64;
        }
        Ok(false)
    }

    // A finish changes only the prepared header. Every durable sector must
    // be from one of those two encodings, including the checksum sector.
    pub(super) fn interrupted_header(
        &self,
        index: usize,
        decision: &super::store::Decision,
        finishing: bool,
        previous: Option<Header>,
    ) -> Result<Option<Header>> {
        if let Some(patience) = self.patience {
            let decision = decision.clone();
            return self.ask(patience, move |disk| {
                disk.interrupted_header(index, &decision, finishing, previous)
            });
        }
        let mut h = Header {
            revision: decision.revision.clone(),
            disk: self.member.clone(),
            decided: false,
            length: MAX_BODY as u32,
        };
        let mut bytes = self.body(index, &h)?;
        // A shorter replacement can leave old blocks beyond its padding.
        let mut stream =
            serde_json::Deserializer::from_slice(&bytes).into_iter::<serde::de::IgnoredAny>();
        if !matches!(stream.next(), Some(Ok(_))) {
            return Ok(None);
        }
        let n = stream.byte_offset();
        if bytes[n..n.next_multiple_of(BLOCK)].iter().any(|b| *b != 0)
            || digest(&bytes[..n]) != h.revision.digest
        {
            return Ok(None);
        }
        bytes.truncate(n);
        let layout: Layout = decode(&bytes)?;
        layout.validate(&h.revision.installation)?;
        if layout.members != decision.required || layout.retired != decision.retired {
            return Ok(None);
        }
        h.length = n as u32;
        let prepared = h.block()?;
        let actual = self.read_block(OFFSETS[index])?;
        let matches = |other: &Block| {
            actual
                .0
                .as_chunks::<512>()
                .0
                .iter()
                .zip(prepared.0.as_chunks::<512>().0)
                .zip(other.0.as_chunks::<512>().0)
                .all(|((got, new), old)| got == new || got == old)
        };
        if finishing {
            h.decided = true;
            if !matches(&h.block()?) {
                return Ok(None);
            }
        } else {
            match self.slot(index)? {
                Slot::Corrupt(None) if matches(&Block([0; BLOCK])) => (),
                Slot::Corrupt(None)
                    if previous
                        .as_ref()
                        .is_some_and(|old| old.block().is_ok_and(|b| matches(&b))) => {}
                Slot::Corrupt(Some(old)) if old.revision.generation < h.revision.generation => (),
                _ => return Ok(None),
            }
        }
        Ok(Some(h))
    }

    pub(super) fn header(&self, index: usize, h: &Header) -> Result<()> {
        self.file
            .write_all_at(&h.block()?.0, OFFSETS[index])
            .map_err(unavailable)?;
        self.file.sync_data().map_err(unavailable)?;
        require(
            matches!(self.slot(index)?,Slot::Valid(got) if *got==*h),
            "slot readback differs",
        )
    }

    pub(super) fn prepare(&self, index: usize, revision: &Revision, body: &[u8]) -> Result<()> {
        require(body.len() <= MAX_BODY, "pool records full")?;
        empty_slots().retain(|(guid, ..)| *guid != self.member.records_guid);
        for (i, chunk) in body.chunks(BLOCK).enumerate() {
            let mut b = Block([0; BLOCK]);
            b.0[..chunk.len()].copy_from_slice(chunk);
            self.file
                .write_all_at(&b.0, OFFSETS[index] + ((i + 1) * BLOCK) as u64)
                .map_err(unavailable)?;
        }
        self.header(
            index,
            &Header {
                revision: revision.clone(),
                disk: self.member.clone(),
                decided: false,
                length: body.len() as u32,
            },
        )
    }

    /// Whether the disk still takes writes. Changes nothing: the end of the
    /// second slot is written as it is.
    fn takes_writes(&self) -> Result<()> {
        self.write_again()?.map_err(unavailable)
    }

    fn write_again(&self) -> Result<std::io::Result<()>> {
        let last = OFFSETS[1] + SLOT_BYTES - BLOCK as u64;
        let block = self.read_block(last)?;
        let written = self.file.write_all_at(&block.0, last);
        Ok(written.and_then(|()| self.file.sync_data()))
    }

    /// Whether the disk answers reads but fails writes. One that times out or
    /// is gone doesn't count.
    pub(super) fn refuses_writes(&self) -> bool {
        let refused = |e: std::io::Error| {
            matches!(
                e.raw_os_error(),
                Some(libc::EIO | libc::EREMOTEIO | libc::EROFS)
            )
        };
        // The other pools wait meanwhile.
        self.ask(AWAKE, move |disk| {
            Ok(disk.write_again()?.is_err_and(refused) && disk.slot(0).is_ok())
        })
        .unwrap_or(false)
    }

    pub(super) fn sync(&self) -> Result<()> {
        self.file.sync_all().map_err(unavailable)
    }
    pub(super) fn finish(&self, index: usize, expected: &Revision) -> Result<()> {
        let Slot::Valid(mut h) = self.slot(index)? else {
            return Err(invalid("missing prepared slot"));
        };
        require(&h.revision == expected, "prepared slot changed")?;
        if h.decided {
            return self.sync();
        }
        h.decided = true;
        self.header(index, &h)
    }
}

impl RecordDisk {
    pub(super) fn check_new(&self, history: &super::store::History) -> Result<()> {
        for i in 0..2 {
            match self.slot(i)? {
                Slot::Empty => (),
                Slot::Valid(h) if !h.decided && history.aborted(&h.revision) => (),
                _ => return Err(invalid("new member is not blank")),
            }
        }
        Ok(())
    }
}

impl RecordDisk {
    /// Only after a terminal decision. Verify the entire two-slot range,
    /// including old payload blocks past the last JSON frame.
    pub(super) fn slots_clear(&self) -> Result<bool> {
        self.zero_range(OFFSETS[0], 2 * SLOT_BYTES)
    }

    fn zero_range(&self, start: u64, len: u64) -> Result<bool> {
        let mut buf = Window::new();
        for offset in (start..start + len).step_by(WINDOW) {
            let remaining = (start + len - offset).min(WINDOW as u64) as usize;
            let bytes = &mut buf.bytes()[..remaining];
            self.file
                .read_exact_at(bytes, offset)
                .map_err(unavailable)?;
            if bytes.iter().any(|b| *b != 0) {
                return Ok(false);
            }
        }
        Ok(true)
    }
    pub(super) fn fingerprints(&self) -> Result<Vec<String>> {
        // The aligned I/O unit may contain eight independently durable
        // physical sectors. Record only nonzero sectors, bound to offsets.
        let mut sectors = Vec::new();
        let mut buf = Window::new();
        for pos in (OFFSETS[0]..OFFSETS[1] + SLOT_BYTES).step_by(WINDOW) {
            self.file
                .read_exact_at(buf.bytes(), pos)
                .map_err(unavailable)?;
            for (i, sector) in buf.bytes().as_chunks::<512>().0.iter().enumerate() {
                if *sector != [0; 512] {
                    sectors.push(format!("{:08x}:{}", pos + i as u64 * 512, digest(sector)));
                }
            }
        }
        Ok(sectors)
    }
    pub(super) fn clear_slots(&self, expected: &[String]) -> Result<()> {
        // A crash may persist any subset of the zero writes. Compare every
        // remaining nonzero sector before modifying even one more byte.
        let observed = self.fingerprints()?;
        let mut remaining = expected.iter();
        require(
            observed.iter().all(|got| remaining.any(|want| want == got)),
            "records changed during retirement",
        )?;
        let mut zero = Window::new();
        for offset in (OFFSETS[0]..OFFSETS[1] + SLOT_BYTES).step_by(WINDOW) {
            self.file
                .write_all_at(zero.bytes(), offset)
                .map_err(unavailable)?;
        }
        self.file.sync_data().map_err(unavailable)?;
        require(self.slots_clear()?, "record erasure verification failed")
    }
}

#[test]
fn a_hanging_disk_is_asked_once() {
    let (go, wait) = std::sync::mpsc::channel::<()>();
    assert_eq!(in_time("hangs", AWAKE, move || wait.recv().is_ok()), None);
    assert_eq!(in_time("hangs", AWAKE, || true), None);
    go.send(()).unwrap();
    while in_time("hangs", AWAKE, || true).is_none() {}
    assert_eq!(in_time("works", AWAKE, || true), Some(true));
}
