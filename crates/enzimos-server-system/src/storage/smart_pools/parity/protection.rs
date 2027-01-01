//! Parity write-protection switching: bitmap when full-width, PPL log when degraded on single parity (switched offline).

use super::super::guard;
use super::super::journal::Journal;
use super::super::records::TierKind;
use super::reshape::{note_unreadable, sys};
use super::*;

/// One array of a set and the disks of it that are there.
pub(super) struct Group<'a> {
    pub journal: Option<&'a Journal>,
    pub members: &'a [ParityMember],
    pub tier: u32,
    pub pool: &'a str,
    pub home: &'a str,
    pub layout: &'a [Member],
    pub md: String,
    pub uuid: &'a str,
    /// The mapping of every member that is there, and its disk.
    pub devices: Vec<(String, &'a str)>,
    /// How many members are not.
    pub lost: usize,
    /// How many may be missing before files are.
    pub spare: usize,
    pub chunk_bytes: u64,
    pub want: &'static str,
}

/// The arrays of a set that need the right protection for their disks.
pub(super) fn groups<'a>(
    journal: &'a Journal,
    pool: &'a str,
    layout: &'a [Member],
    set: &'a ParitySet,
) -> Vec<Group<'a>> {
    let group = |tier: u32, uuid, members: &'a [ParityMember], chunk_bytes, spare| {
        let dev = |m: &'a ParityMember| {
            let name = span::tier_dm_name(pool, &m.member_guid, &set.home_id, tier);
            (format!("/dev/mapper/{name}"), m.member_guid.as_str())
        };
        Group {
            journal: Some(journal),
            members,
            tier,
            pool,
            home: &set.home_id,
            layout,
            md: span::tier_md_path(pool, &set.home_id, tier),
            uuid,
            devices: there(members).map(dev).collect(),
            lost: absent_slots(members).len(),
            spare,
            chunk_bytes,
            want: if spare > 1 || complete(members) {
                "bitmap"
            } else {
                "ppl"
            },
        }
    };
    let base = group(
        0,
        &set.md_uuid,
        &set.members,
        set.chunk_bytes,
        1 + usize::from(dual(set)),
    );
    let striped = set.extra_tiers.iter();
    let striped = striped.filter(|t| t.kind == TierKind::Raid5Ppl);
    std::iter::once(base)
        .chain(striped.map(|t| group(t.tier_index, &t.md_uuid, &t.members, RAID5_CHUNK_BYTES, 1)))
        .collect()
}

impl Group<'_> {
    pub fn headers(&self) -> Result<Vec<MemberExamine>> {
        let read = |(dev, _): &(String, &str)| {
            let m = parse_member_header(&command("mdadm", &["--examine", dev])?)?;
            require(m.array_uuid == self.uuid, "a different array came back")?;
            Ok(m)
        };
        self.devices.iter().map(read).collect()
    }

    /// The list of bad blocks of a disk that joined later takes the room of the
    /// log. It has to go while all disks are there.
    pub fn fits(&self, headers: &[MemberExamine]) -> bool {
        headers.iter().all(|m| {
            m.protected
                && m.has_ppl == (self.want == "ppl")
                && (self.spare > 1 || self.want == "ppl" || !m.listed)
        })
    }

    fn assemble(&self, update: Option<&str>) -> Result<()> {
        let uuid = format!("--uuid={}", self.uuid);
        let mut args = vec!["--assemble", &self.md, &uuid];
        if self.lost > 0 {
            args.push("--run");
        }
        args.extend(update);
        args.extend(self.devices.iter().map(|(dev, _)| dev.as_str()));
        if let Some(j) = self.journal {
            missed::before_assembly(j, self.pool, self.home, self.tier, self.members, &args);
        }
        command("mdadm", &args).map(drop)
    }

    pub fn stop(&self) -> Result<()> {
        let name = |(dev, _): &(String, &str)| dev.trim_start_matches("/dev/mapper/").to_owned();
        guard::verified_md_stop(
            &self.md,
            Some(self.uuid),
            &self.devices.iter().map(name).collect(),
        )
    }

    /// Gives the array the protection it needs and leaves it running. Nothing
    /// may use it meanwhile.
    pub fn switch(&self) -> Result<()> {
        if !Path::new(&self.md).try_exists().map_err(unavailable)? {
            self.assemble(None)?;
        }
        // A stop during an earlier change can leave it frozen.
        reshape::live::thaw(&self.md)?;
        reshape::wait(&self.md, self.lost)?;
        if self.fits(&self.headers()?) {
            return Ok(());
        }
        let restart = |update: Option<&str>| {
            self.stop()?;
            self.assemble(update)
        };
        unprotect(&self.md, || restart(None))?;
        self.protect(&restart)?;
        require(
            self.fits(&self.headers()?),
            "the protection of the array did not change",
        )
    }

    /// Switches the write protection of an array without one on. `restart`
    /// stops it and starts it again, with an update of the headers.
    pub fn protect(&self, restart: &dyn Fn(Option<&str>) -> Result<()>) -> Result<()> {
        // The bad-block logs can take the room that the protection needs.
        let mut update = "--update=no-bbl";
        if !reshape::with_bad_blocks(&self.devices)?.is_empty() {
            require(
                self.lost == 0,
                "blocks of a disk can't be read while another is missing",
            )?;
            // md tries a block again only after a new start.
            restart(None)?;
            reshape::rewrite_bad_blocks(&self.md, self.chunk_bytes)?;
            restart(None)?;
            let left = reshape::with_bad_blocks(&self.devices)?;
            if left.len() > self.spare {
                // Nothing can compute these blocks anymore. The check that follows
                // names the files that may be damaged.
                let journal = self
                    .journal
                    .ok_or_else(|| invalid("a new disk is damaged"))?;
                rebuild::note_forced(journal, self.pool, self.home)?;
                update = "--update=force-no-bbl";
            } else if !left.is_empty() {
                // Without the record, older data would replace what the other disks
                // still know.
                return Err(note_unreadable(self.layout, &left));
            }
        }
        restart(Some(update))?;
        if self.want == "bitmap" {
            command("mdadm", &["--grow", &self.md, "--bitmap=internal"])?;
        } else {
            change_policy(&self.md, "--consistency-policy=ppl")?;
        }
        require(
            sys(&self.md, "consistency_policy")? == self.want,
            "the protection of the array did not change",
        )?;
        // Reopen from disk to verify durable policy on all members.
        restart(None)
    }
}

/// Changing the log resizes md's stripes. A resync using them can hang
/// both operations. Assembly can start one even after the last wait.
fn change_policy(md: &str, policy: &str) -> Result<()> {
    let lost = sys(md, "degraded")?.parse::<usize>().map_err(invalid)?;
    loop {
        reshape::wait(md, lost)?;
        let change: Result<bool> = (|| {
            reshape::live::freeze(md)?;
            require(
                sys(md, "sync_action")? == "frozen"
                    && sys(md, "reshape_position")? == "none"
                    && sys(md, "degraded")? == lost.to_string(),
                "the array did not pause",
            )?;
            // A resync may have started between waiting and freezing.
            if lost == 0 && sys(md, "resync_start")? != "none" {
                return Ok(false);
            }
            command("mdadm", &["--grow", md, policy])?;
            Ok(true)
        })();
        reshape::live::thaw(md)?;
        if change? {
            return Ok(());
        }
        std::thread::sleep(Duration::from_millis(250));
    }
}

/// Switches the write protection of an array off.
pub(super) fn unprotect(md: &str, restart: impl FnOnce() -> Result<()>) -> Result<()> {
    let policy = || sys(md, "consistency_policy");
    match policy()?.as_str() {
        "ppl" => {
            // Stop first to drain the last log flush; freeing the log while a flush runs hangs md.
            restart()?;
            change_policy(md, "--consistency-policy=resync")?;
        }
        "bitmap" => {
            // md refuses for a moment after it was started.
            let started = Instant::now();
            while let Err(e) = command("mdadm", &["--grow", md, "--bitmap=none"]) {
                if policy()? == "resync" {
                    break;
                }
                if started.elapsed() > Duration::from_secs(5) {
                    return Err(e);
                }
                std::thread::sleep(Duration::from_millis(200));
            }
        }
        "resync" => (),
        _ => return Err(invalid("unexpected array protection")),
    }
    require(policy()? == "resync", "the array kept its protection")
}

/// Gives the arrays of a set the memory that the admission counts for them.
pub(super) fn cache_stripes(pool: &str, set: &ParitySet) {
    let pages = super::super::ledger::stripe_cache_mib() * 256;
    for md in span::all_tier_md_paths(pool, set) {
        // A mirror has no such cache.
        if let Ok(path) = rebuild::sysfs(&md, "stripe_cache_size")
            && path.exists()
            && let Err(e) = std::fs::write(&path, pages.to_string())
        {
            tracing::warn!(pool, md, %e, "parity cache not enlarged");
        }
    }
}
