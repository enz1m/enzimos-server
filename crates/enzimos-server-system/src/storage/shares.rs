//! SMB3 shares (signing required) and share user accounts in `enzimos-shares`.
//! Samba alone enforces access per share: on disk every folder belongs to the group.
//! Unknown names map to `enzimos-guest` only while a share is public, and only public shares accept it.

use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{Mutex, MutexGuard};
use std::time::{Duration, Instant};

use enzimos_server_protocol::{
    AccessLevel, EffectiveAccess, GroupAccess, Share, ShareAccess, ShareGroup, ShareLevel,
};
use serde_json::{Value, json};

use super::access::{Change, View, changes, check_entries, effective, named, public_level};
use super::state::{Durable, Runtime, ShareConfig, StateFiles};
use super::{POOL_ROOT, param_str, run, try_run, valid_name};
use crate::operation::Refusal;
use crate::provider::{ProgressFn, Provider, RunFuture};

pub(super) fn prepare_adopted(root: &std::os::fd::OwnedFd, folder: &str) -> Result<(), Refusal> {
    let group = nix::unistd::Group::from_name(GROUP)
        .ok()
        .flatten()
        .ok_or_else(|| Refusal("share-config-failed", "Missing share group".into()))?;
    let fd = crate::safe_fs::open_dir_beneath(root, std::path::Path::new(folder))
        .map_err(|e| Refusal("command-failed", format!("{folder}: {e}")))?;
    nix::unistd::fchown(&fd, None, Some(group.gid))
        .and_then(|()| {
            nix::sys::stat::fchmod(&fd, nix::sys::stat::Mode::from_bits_truncate(0o2770))
        })
        .map_err(|e| Refusal("share-config-failed", format!("{folder}: {e}")))
}

/// The group of share logins, created by the package's sysusers file.
pub const GROUP: &str = "enzimos-shares";
/// The account password-free visitors act as; in the share group, so the
/// files they write stay readable by share users.
pub const GUEST: &str = "enzimos-guest";
/// Marks system users this server created.
pub const COMMENT: &str = "enzimOS Server account";
const SMB_CONF: &str = "/etc/samba/smb.conf";
/// Runtime-only share stanzas under tmpfs `/run`: always empty after reboot so
/// stale exports for locked encrypted pools can never be served before unlock.
pub const RUNTIME_SHARES_CONF: &str = "/run/enzimos-server/smb-shares.conf";
fn days(p: &Value, default: u16) -> Result<u16, Refusal> {
    match p.get("recycleDays") {
        None => Ok(default),
        Some(v) => v
            .as_u64()
            .filter(|n| *n <= 365)
            .map(|n| n as u16)
            .ok_or_else(|| {
                Refusal(
                    "request-invalid",
                    "Choose zero to disable recycling or 1 to 365 days".into(),
                )
            }),
    }
}

pub struct SmbOptions {
    pub state: StateFiles,
}
impl Provider for SmbOptions {
    fn name(&self) -> &'static str {
        "smb-options"
    }
    fn plan(&self, p: &Value) -> Result<Value, Refusal> {
        let value = p["multichannel"]
            .as_bool()
            .ok_or_else(|| Refusal("request-invalid", "Choose Multichannel on or off".into()))?;
        Ok(json!({"multichannel":value}))
    }
    fn run(&self, p: Value, _: ProgressFn) -> RunFuture {
        let state = self.state.clone();
        Box::pin(async move {
            tokio::task::spawn_blocking(move || {
                state.update_durable(|d| {
                    d.multichannel = p["multichannel"] == true;
                    Ok(())
                })?;
                apply(&state)?;
                Ok(p)
            })
            .await
            .map_err(|e| Refusal("internal", e.to_string()))?
        })
    }
}

// Do not adopt a pre-existing directory of the same name. The sticky
// group directory lets Samba create private user repositories under it.
pub(crate) fn recycle_root(
    base: &std::fs::File,
    create: Option<u32>,
) -> std::io::Result<std::os::fd::OwnedFd> {
    use nix::fcntl::{OFlag, openat};
    use nix::sys::stat::{Mode, fstat, mkdirat};
    let made = if create.is_some() {
        match mkdirat(base, ".recycle", Mode::S_IRWXU) {
            Ok(()) => true,
            Err(nix::errno::Errno::EEXIST) => false,
            Err(e) => return Err(e.into()),
        }
    } else {
        false
    };
    let flags = OFlag::O_NOFOLLOW | OFlag::O_CLOEXEC;
    let dir = openat(base, ".recycle", flags | OFlag::O_DIRECTORY, Mode::empty())?;
    if fstat(&dir)?.st_uid != 0 {
        return Err(std::io::Error::other(
            "Move the existing .recycle directory first",
        ));
    }
    let marker = ".enzimos-managed";
    if made && let Some(gid) = create {
        openat(
            &dir,
            marker,
            flags | OFlag::O_CREAT | OFlag::O_EXCL | OFlag::O_WRONLY,
            Mode::S_IRUSR,
        )?;
        crate::safe_fs::own(&dir, 0, gid, 0o3770)?;
    }
    let file = openat(&dir, marker, flags | OFlag::O_NONBLOCK, Mode::empty())?;
    let st = fstat(&file)?;
    if st.st_uid != 0 || st.st_mode & nix::libc::S_IFMT != nix::libc::S_IFREG {
        return Err(std::io::Error::other("Invalid recycle repository"));
    }
    Ok(dir)
}

// Anchor the walk to an opened directory. Never follow a replacement link or
// age a file by its original modification time. A rename changes ctime.
pub fn expire_recycle(state: &StateFiles, now: i64) {
    use std::os::fd::AsRawFd;
    use std::sync::atomic::{AtomicI64, Ordering};
    static LAST: AtomicI64 = AtomicI64::new(0);
    if now.saturating_sub(LAST.load(Ordering::Relaxed)) < 3600 {
        return;
    }
    LAST.store(now, Ordering::Relaxed);
    crate::files::expire_deleted(state, now);
    let Ok(shares) = eligible_shares(state) else {
        return;
    };
    for s in shares
        .into_iter()
        .filter(|s| !s.read_only && (1..=365).contains(&s.recycle_days))
    {
        let Ok(dir) = crate::safe_fs::open_dir(Path::new(&s.path))
            .and_then(|fd| recycle_root(&fd.into(), None))
        else {
            continue;
        };
        let age = format!("+{}", u32::from(s.recycle_days) * 1440);
        // Moving a folder changes only its own ctime. Share folders have group
        // rights, while Samba creates its bin directories with mode 0700.
        // -delete implies -depth, which would defeat -prune.
        let status = Command::new("find")
            .current_dir(format!("/proc/self/fd/{}", dir.as_raw_fd()))
            .args([
                "-P",
                ".",
                "-xdev",
                "-mindepth",
                "1",
                "-ignore_readdir_race",
                "-type",
                "d",
                "-perm",
                "/070",
                "!",
                "-cmin",
                &age,
                "-prune",
                "-o",
                "!",
                "-name",
                ".enzimos-managed",
                "-cmin",
                &age,
                "(",
                "(",
                "-type",
                "f",
                "-o",
                "-type",
                "l",
                ")",
                "-execdir",
                "/usr/bin/rm",
                "-f",
                "--",
                "{}",
                "+",
                "-o",
                "-type",
                "d",
                "-empty",
                "-execdir",
                "/usr/bin/rmdir",
                "--",
                "{}",
                "+",
                ")",
            ])
            .stderr(Stdio::null())
            .status();
        if !status.is_ok_and(|s| s.success()) {
            tracing::warn!(share=%s.name,"Recycle cleanup incomplete")
        }
    }
}

pub fn valid_user(name: &str) -> bool {
    valid_name(name)
}

pub(super) fn reserved_section(name: &str) -> bool {
    matches!(
        name.to_ascii_lowercase().as_str(),
        "global" | "homes" | "printers" | "print$" | "ipc$"
    )
}

pub(crate) fn valid_share_name(name: &str) -> bool {
    valid_name(name) && !reserved_section(name)
}

/// Refuses a name that a Smart Pool folder has on the network.
pub(crate) fn check_free(state: &StateFiles, name: &str) -> Result<(), Refusal> {
    if super::smart_pools::names::taken(state)?
        .iter()
        .any(|n| n.eq_ignore_ascii_case(name))
    {
        return Err(Refusal(
            "name-taken",
            format!("A Smart Pool folder is already shared as {name}"),
        ));
    }
    Ok(())
}

/// Keeps a free name from being given to a Smart Pool folder until the share
/// is saved.
pub(crate) fn reserve(
    state: &StateFiles,
    name: &str,
) -> Result<std::sync::MutexGuard<'static, ()>, Refusal> {
    let held = super::smart_pools::names::hold()?;
    check_free(state, name)?;
    Ok(held)
}

pub fn render(shares: &[ShareConfig], groups: &[ShareGroup]) -> String {
    configured(shares, groups, false)
}
fn configured(shares: &[ShareConfig], groups: &[ShareGroup], multichannel: bool) -> String {
    // Samba takes a directory lease back only for changes made through Samba. With leases, a
    // connected computer never sees files that the server or its apps add.
    let mut out = String::from(
        "# Written by enzimOS Server; changes here are replaced.\n\
         [global]\n\
         \tserver string = enzimOS Server\n\
         \tserver role = standalone server\n\
         \tsecurity = user\n\
         \tpassdb backend = tdbsam\n\
         \trestrict anonymous = 2\n\
         \tserver min protocol = SMB3_00\n\
         \tserver signing = mandatory\n\
         \tsmb encrypt = desired\n\
         \tdisable netbios = yes\n\
         \tsmb ports = 445\n\
         \tload printers = no\n\
         \tprinting = bsd\n\
         \tprintcap name = /dev/null\n\
         \tdisable spoolss = yes\n\
         \tunix extensions = no\n\
         \tsmb3 directory leases = no\n\
         \tmulticast dns register = no\n\
         \tlog level = 1\n",
    );
    out.push_str(if multichannel {
        "\tserver multi channel support = yes\n"
    } else {
        "\tserver multi channel support = no\n"
    });
    if shares.iter().any(|s| public_level(s).is_some()) {
        out.push_str(&format!(
            "\tmap to guest = Bad User\n\tguest account = {GUEST}\n"
        ));
    } else {
        out.push_str("\tmap to guest = never\n");
    }
    // Macs negotiate Apple's SMB extensions on their first connection, so
    // with a Time Machine share they are on for every share.
    if shares.iter().any(|s| s.time_machine.is_some()) {
        out.push_str(
            "\tvfs objects = enzim_list catia fruit streams_xattr\n\
             \tfruit:metadata = stream\n\
             \tfruit:model = MacSamba\n\
             \tfruit:posix_rename = yes\n\
             \tfruit:veto_appledouble = no\n\
             \tfruit:nfs_aces = no\n\
             \tfruit:wipe_intentionally_left_blank_rfork = yes\n\
             \tfruit:delete_empty_adfiles = yes\n",
        );
    } else {
        out.push_str("\tvfs objects = enzim_list\n");
    }
    for share in shares {
        if !valid_share_name(&share.name) {
            continue;
        }
        let guest = public_level(share);
        let everyone = guest.into_iter().flat_map(|level| {
            let level = match level {
                ShareLevel::Read => AccessLevel::Read,
                ShareLevel::Write => AccessLevel::Write,
            };
            // Samba checks a signed-in user against the lists, never as the
            // guest, so a public share lists both.
            [GUEST.to_owned(), format!("@{GROUP}")].map(|user| (user, level))
        });
        let entries: Vec<(String, AccessLevel)> = named(share, groups)
            .into_iter()
            .map(|EffectiveAccess { user, level, .. }| (user, level))
            .filter(|(_, level)| *level != AccessLevel::None)
            .chain(everyone)
            .collect();
        let users = |writers: bool| {
            entries
                .iter()
                .filter(|(_, level)| !writers || *level == AccessLevel::Write)
                .map(|(user, _)| user.as_str())
                .collect::<Vec<_>>()
                .join(" ")
        };
        out.push_str(&format!("\n[{}]\n\tpath = {}\n", share.name, share.path));
        // An empty list would mean "everyone" to Samba; nobody is meant.
        let valid = users(false);
        out.push_str(&format!(
            "\tvalid users = {}\n",
            if valid.is_empty() {
                "@nobody-has-access"
            } else {
                &valid
            }
        ));
        out.push_str(&format!(
            "\tread only = yes\n\tbrowseable = yes\n\taccess based share enum = yes\n\tguest ok = {}\n",
            if guest.is_some() { "yes" } else { "no" }
        ));
        if share.read_only && !share.source.starts_with("mount:") {
            // Imported storage is mounted read-only; files keep the other
            // system's owners, so reads go through root.
            out.push_str("\tforce user = root\n");
        } else {
            let shadow = super::shadow::enabled(share);
            let recycle = share.recycle_days > 0 && !share.read_only;
            if shadow || recycle {
                let apple = if shares.iter().any(|s| s.time_machine.is_some()) {
                    "catia fruit streams_xattr "
                } else {
                    ""
                };
                let modules = match (shadow, recycle) {
                    (true, true) => "shadow_copy2 recycle",
                    (true, false) => "shadow_copy2",
                    _ => "recycle",
                };
                out.push_str(&format!("\tvfs objects = enzim_list {apple}{modules}\n"));
                if recycle {
                    out.push_str("\trecycle:repository = .recycle/%U\n\trecycle:keeptree = yes\n\trecycle:versions = yes\n\trecycle:touch = yes\n\trecycle:directory_mode = 0700\n\trecycle:subdir_mode = 0700\n\trecycle:exclude_dir = .recycle\n");
                }
                if shadow {
                    out.push_str(&format!("\tshadow:snapdir = {}/{}\n\tshadow:mountpoint = {}\n\tshadow:format = @GMT-%Y.%m.%d-%H.%M.%S\n\tshadow:localtime = no\n\tshadow:fixinodes = yes\n",
                    super::shadow::ROOT, share.source, share.path));
                }
            }
            let writers = users(true);
            if !writers.is_empty() {
                out.push_str(&format!("\twrite list = {writers}\n"));
            }
            out.push_str(&format!(
                "\tforce group = {GROUP}\n\tcreate mask = 0660\n\tdirectory mask = 2770\n"
            ));
            if let Some(tm) = &share.time_machine {
                out.push_str("\tfruit:time machine = yes\n");
                if let Some(max) = tm.max_bytes {
                    out.push_str(&format!("\tfruit:time machine max size = {max}\n"));
                }
            }
        }
    }
    out
}

/// Emits deny-all sections for every share so closed shares stay known to Samba instead of appearing missing.
/// Open share sections appear later and must override every parameter set here.
pub(super) fn refusals<'a>(names: impl IntoIterator<Item = &'a str>) -> String {
    names
        .into_iter()
        .filter(|name| !reserved_section(name))
        .map(|name| {
            format!(
                "[{name}]\n\tpath = /var/empty\n\tvalid users = @nobody-has-access\n\tread only = yes\n\tguest ok = no\n\taccess based share enum = yes\n"
            )
        })
        .collect()
}

const AVAHI_SMB: &str = "/etc/avahi/services/enzimos-server-smb.service";

pub fn avahi(shares: &[ShareConfig], smart: bool) -> Option<String> {
    if shares.is_empty() && !smart {
        return None;
    }
    let mut out = String::from(
        "<?xml version=\"1.0\" standalone='no'?>\n\
         <!DOCTYPE service-group SYSTEM \"avahi-service.dtd\">\n\
         <!-- Written by enzimOS Server; changes here are replaced. -->\n\
         <service-group>\n  <name replace-wildcards=\"yes\">%h</name>\n\
         \x20 <service><type>_smb._tcp</type><port>445</port></service>\n",
    );
    let machines: Vec<&ShareConfig> = shares.iter().filter(|s| s.time_machine.is_some()).collect();
    if !machines.is_empty() {
        out.push_str(
            "  <service><type>_device-info._tcp</type><port>0</port>\
             <txt-record>model=TimeCapsule8,119</txt-record></service>\n\
             \x20 <service><type>_adisk._tcp</type><port>9</port>\n\
             \x20   <txt-record>sys=waMa=0,adVF=0x100</txt-record>\n",
        );
        for (n, share) in machines.iter().enumerate() {
            // Share names are lowercase letters, digits, - and _.
            out.push_str(&format!(
                "    <txt-record>dk{n}=adVN={},adVF=0x82</txt-record>\n",
                share.name
            ));
        }
        out.push_str("  </service>\n");
    }
    out.push_str("</service-group>\n");
    Some(out)
}

/// Whether anything is shared, Smart Pool folders included.
pub fn sharing(state: &StateFiles) -> bool {
    !list(state).is_empty() || smart_include(super::smart_pools::readiness::INCLUDE)
}

fn smart_include(path: &str) -> bool {
    use std::os::unix::fs::MetadataExt;
    std::fs::symlink_metadata(path)
        .is_ok_and(|m| m.is_file() && m.uid() == 0 && m.mode() & 0o077 == 0 && m.len() > 0)
}

#[test]
fn invalid_smart_include_is_omitted() {
    use std::os::unix::fs::{PermissionsExt, symlink};
    let d = tempfile::tempdir().unwrap();
    let p = d.path().join("config");
    std::fs::write(&p, "[bad]").unwrap();
    std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o644)).unwrap();
    assert!(!smart_include(p.to_str().unwrap()));
    let link = d.path().join("link");
    symlink(p, &link).unwrap();
    assert!(!smart_include(link.to_str().unwrap()));
}

/// Whether something is mounted at exactly this path. The table of mounts would
/// wait for the disks of every Btrfs in it.
fn mount_point(at: &Path) -> bool {
    use rustix::fs::{AtFlags, CWD, StatxAttributes, StatxFlags, statx};
    let flags = AtFlags::SYMLINK_NOFOLLOW | AtFlags::NO_AUTOMOUNT;
    statx(CWD, at, flags, StatxFlags::BASIC_STATS)
        .is_ok_and(|st| st.stx_attributes.contains(StatxAttributes::MOUNT_ROOT))
}

fn left_behind(mounted: impl Fn(&Path) -> bool, path: &str) -> bool {
    let pools = Path::new(POOL_ROOT);
    let below = |at: &&Path| at.starts_with(pools) && *at != pools;
    let mut on_the_way = Path::new(path).ancestors().take_while(below).peekable();
    on_the_way.peek().is_some() && !on_the_way.any(mounted)
}

/// Whether a folder of a ZFS or Btrfs pool from another system shows its own files: each dataset
/// on the way to it is mounted, and nothing else is. Without its dataset, the folder below shows.
pub fn is_open_folder(path: &str) -> bool {
    let Some((pool, rel)) = Path::new(path)
        .strip_prefix(POOL_ROOT)
        .ok()
        .and_then(Path::to_str)
        .and_then(|p| p.split_once('/'))
    else {
        return false;
    };
    super::way::is_own(Path::new(POOL_ROOT), pool, Path::new(rel), |name| {
        let out = Command::new("zfs")
            .args(["list", "-H", "-t", "filesystem", "-o", "name", name])
            .env("LC_ALL", "C")
            .output()?;
        let said = String::from_utf8_lossy(&out.stderr);
        match out.status.success() {
            true => Ok(true),
            false if said.contains("does not exist") => Ok(false),
            false => Err(std::io::Error::other(said.into_owned())),
        }
    })
    .unwrap_or(false)
}

/// Refuses a folder whose dataset isn't open: other files, or none, show there.
pub fn require_shown(durable: &Durable, source: &str) -> Result<(), Refusal> {
    let pool = source.split('/').next().unwrap_or_default();
    let datasets = |p: &super::state::ManagedPool| {
        p.kind == enzimos_server_protocol::PoolKind::Zfs && !p.is_adopted_cache()
    };
    let asked = durable.foreign.contains(pool)
        || durable.pools.iter().any(|p| p.name == pool && datasets(p));
    if !asked || is_open_folder(&format!("{POOL_ROOT}/{source}")) {
        return Ok(());
    }
    Err(Refusal(
        "folder-closed",
        format!("{source} isn't open; open it on the Storage page first"),
    ))
}

/// Whether a share of a pool from another system shows what it was made for.
fn is_shown(pools: &[super::state::ManagedPool], share: &ShareConfig) -> bool {
    is_open_folder(&share.path)
        && (share.folder || super::mounted_exactly_in(pools, &share.source, &share.path))
}

/// Filters durable shares to those whose backing pool is unlocked and mounted,
/// for encrypted pools with that exact dataset/subvolume. Those on a pool that
/// is open read-only are read-only too.
pub fn eligible_shares(state: &StateFiles) -> Result<Vec<ShareConfig>, Refusal> {
    let durable = state.durable_checked()?;
    let runtime = state.runtime();
    let mut out = Vec::new();
    for mut share in durable.shares {
        let pool_name = share.source.split('/').next().unwrap_or("");
        if super::unreadable::is(pool_name) {
            continue;
        }
        match runtime.locked_pools.get(pool_name).map(String::as_str) {
            None => {}
            Some(super::mirror::READ_ONLY) => {
                share.read_only = true;
                share.time_machine = None;
            }
            Some(_) => continue,
        }
        if let Some(pool) = durable.pools.iter().find(|p| p.name == pool_name)
            && (left_behind(mount_point, &share.path)
                || pool.encrypted
                    && !super::mounted_exactly_in(&durable.pools, &share.source, &share.path)
                    && !super::cache::shows(pool, &share.path)
                || durable.foreign.contains(pool_name) && !is_shown(&durable.pools, &share))
        {
            continue;
        }
        out.push(share);
    }
    out.extend(runtime.imports.into_iter().flat_map(|i| i.shares));
    if out.iter().any(|s| !valid_share_name(&s.name)) {
        return Err(Refusal(
            "request-invalid",
            "invalid or reserved Samba section".into(),
        ));
    }
    Ok(out)
}

pub fn sync_runtime_exports(state: &StateFiles) -> Result<(), Refusal> {
    apply(state)
}

/// Writes tmpfs SMB/NFS exports during early boot without calling `systemctl` (avoids boot-ordering deadlock).
pub fn sync_runtime_exports_at_boot(state: &StateFiles) -> Result<(), Refusal> {
    let mut shares = eligible_shares(state)?;
    super::shadow::refresh(state, &shares)?;
    super::mounts::exports(state, &mut shares)
        .map_err(|e| Refusal("share-config-failed", e.to_string()))?;
    super::nfs::write_runtime_exports(&shares)?;
    shares.retain(smb_enabled);
    let durable = state.durable_checked()?;
    let full = configured(&shares, &durable.groups, durable.multichannel);
    let share_stanzas = match full.find("\n[") {
        Some(idx) => &full[idx + 1..],
        None => "",
    };
    let _ = std::fs::create_dir_all("/run/enzimos-server");
    let tmp_rt = format!("{RUNTIME_SHARES_CONF}.new");
    std::fs::write(&tmp_rt, share_stanzas)
        .map_err(|e| Refusal("share-config-failed", e.to_string()))?;
    std::fs::rename(&tmp_rt, RUNTIME_SHARES_CONF)
        .map_err(|e| Refusal("share-config-failed", e.to_string()))?;
    Ok(())
}

/// Writes `smb.conf` (global + include of tmpfs `RUNTIME_SHARES_CONF`) and makes
/// Samba use it: running while there are verified unlocked shares, stopped otherwise.
pub fn apply(state: &StateFiles) -> Result<(), Refusal> {
    finish(state, configure(state, None)?)
}

/// Like [`apply`], after a change that takes shares away. Stops SMB when the
/// new configuration can't be used, so the old one doesn't stay in force.
pub fn apply_removal(state: &StateFiles) -> Result<(), Refusal> {
    finish(state, configure_or_stop(state)?)
}

fn finish(state: &StateFiles, applied: Applied) -> Result<(), Refusal> {
    let now = View::new(&state.durable_checked()?, &state.runtime());
    if let Err(e) = close_withdrawn(&applied.shares, &now, &[], try_run) {
        tracing::warn!(%e, "SMB sessions not checked");
    }
    applied.other
}

/// Like [`apply_removal`], and fails unless everyone who had more access
/// `before` was disconnected.
pub fn apply_access(state: &StateFiles, before: &View) -> Result<(), Refusal> {
    let applied = configure_or_stop(state)?;
    let now = View::new(&state.durable_checked()?, &state.runtime());
    let mut users = logins();
    users.push(GUEST.to_owned());
    let mut lowered = changes(before, &now, &users);
    lowered.retain(|c| c.from == AccessLevel::Write);
    close_withdrawn(&applied.shares, &now, &lowered, try_run)?;
    applied.other
}

/// Shares waiting for their folder, and whether SMB or its advertisement needs another try.
static PENDING: Mutex<(Vec<PathBuf>, bool)> = Mutex::new((Vec::new(), false));

fn pending() -> MutexGuard<'static, (Vec<PathBuf>, bool)> {
    PENDING.lock().unwrap_or_else(|e| e.into_inner())
}

fn configure_or_stop(state: &StateFiles) -> Result<Applied, Refusal> {
    configure(state, None).map_err(|e| {
        pending().1 = true;
        let stopped = drive_samba(false).is_ok();
        tracing::error!(error = %e.1, stopped, "SMB configuration not applied");
        let then = if stopped {
            "SMB was stopped so that nobody keeps the old access. It starts again once the problem is fixed"
        } else {
            "SMB could not be stopped either. Restart the server to end the old access"
        };
        Refusal(
            "share-config-failed",
            format!("The change is saved, but Samba could not use it. {then}. {}", e.1),
        )
    })
}

/// Tries again when a share's folder or pool is back or SMB had to be stopped.
pub fn retry(state: &StateFiles) {
    {
        let mut rule = SMB_RETRY.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(allow) = *rule {
            *rule = smb_rule(allow);
        }
    }
    let (left_out, retry_config) = pending().clone();
    let back = |path: &PathBuf| crate::apps::boundary::check_share(state, path).is_ok();
    let served = std::fs::read_to_string(RUNTIME_SHARES_CONF).unwrap_or_default();
    let opened = || {
        eligible_shares(state).unwrap_or_default().iter().any(|s| {
            smb_enabled(s)
                && !left_out.iter().any(|p| p == Path::new(&s.path))
                && !served.lines().any(|line| line == format!("[{}]", s.name))
        })
    };
    if (retry_config || left_out.iter().any(back) || opened())
        && let Err(e) = apply(state)
    {
        tracing::warn!(%e, "shares not applied again");
    }
}

fn smb_enabled(s: &ShareConfig) -> bool {
    !s.source.starts_with("mount:") || !s.access.is_empty()
}

pub(super) fn apply_config(state: &StateFiles, limit: Option<Duration>) -> Result<bool, Refusal> {
    let applied = configure(state, limit)?;
    applied.other.map(|()| applied.smart)
}

struct Applied {
    smart: bool,
    shares: Vec<ShareConfig>,
    other: Result<(), Refusal>,
}

/// Splits off the paths of the writable shares that fail `check`. One missing
/// folder must not keep changes to the other shares from Samba.
fn leave_out(
    shares: &mut Vec<ShareConfig>,
    check: impl Fn(&Path) -> Result<(), Refusal>,
) -> Vec<PathBuf> {
    let mut left_out = Vec::new();
    shares.retain(|share| {
        let path = Path::new(&share.path);
        let Err(e) = (if share.read_only { Ok(()) } else { check(path) }) else {
            return true;
        };
        tracing::warn!(share = %share.name, error = %e.1, "share left out");
        left_out.push(path.to_owned());
        false
    });
    left_out
}

/// Lets a service through the server zone, or no longer. Storage is held while
/// shares are opened, so nothing slow runs for what is saved already.
pub(super) fn allow_service(name: &str, allow: bool) {
    let _ = allow_services(&[name], allow);
}

// Serialize retries with configuration changes so an old retry cannot
// reopen the zone after the last share was removed.
static SMB_RETRY: Mutex<Option<bool>> = Mutex::new(None);

fn smb_rule(allow: bool) -> Option<bool> {
    let (online, saved) = allow_services(&["samba", "ws-discovery", "ws-discovery-udp"], allow);
    let retry = pending_rule(
        allow,
        saved,
        online.then(|| {
            try_run(
                "firewall-cmd",
                &["--zone=enzimos-server", "--list-services"],
            )
        }),
    );
    if retry.is_some() {
        tracing::warn!(allow, "SMB firewall rule pending");
    }
    retry
}

// Offline there is only the saved zone. Online a failed list query
// proves neither membership nor removal, even if the batch succeeded.
fn pending_rule(allow: bool, saved: bool, runtime: Option<Option<String>>) -> Option<bool> {
    let matches = runtime.is_none_or(|list| {
        list.is_some_and(|s| s.split_whitespace().any(|name| name == "samba") == allow)
    });
    (!saved || !matches).then_some(allow)
}

#[test]
fn a_saved_rule_does_not_hide_a_failed_runtime_change() {
    assert_eq!(
        pending_rule(true, true, Some(Some("ws-discovery".into()))),
        Some(true)
    );
    assert_eq!(pending_rule(true, true, Some(Some("samba".into()))), None);
    assert_eq!(pending_rule(false, true, Some(None)), Some(false));
}

fn allow_services(names: &[&str], allow: bool) -> (bool, bool) {
    let online = try_run("systemctl", &["is-active", "--quiet", "firewalld.service"]).is_some();
    let saved = (!online)
        .then(|| std::fs::read_to_string("/etc/firewalld/zones/enzimos-server.xml").ok())
        .flatten();
    let verb = if allow { "add" } else { "remove" };
    let changes: Vec<_> = names
        .iter()
        .filter(|name| {
            saved
                .as_ref()
                .is_none_or(|zone| zone.contains(&format!("<service name=\"{name}\"")) != allow)
        })
        .map(|name| format!("--{verb}-service={name}"))
        .collect();
    if changes.is_empty() {
        return (online, true);
    }
    // One zone update for SMB and both discovery services. Runtime and
    // permanent rules still need separate calls when firewalld is running.
    let mut args = vec!["--zone=enzimos-server"];
    args.extend(changes.iter().map(String::as_str));
    if online {
        let _ = try_run("firewall-cmd", &args);
        args.push("--permanent");
        (true, try_run("firewall-cmd", &args).is_some())
    } else {
        (false, try_run("firewall-offline-cmd", &args).is_some())
    }
}

// Cross-process lock so an older share view never replaces a newer one from a Smart Pool closer.
fn turn(limit: Option<Duration>) -> std::io::Result<std::fs::File> {
    use std::os::unix::fs::OpenOptionsExt;
    std::fs::create_dir_all("/run/enzimos-server")?;
    let file = std::fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .mode(0o600)
        .open("/run/enzimos-server/smb.lock")?;
    let Some(limit) = limit else {
        file.lock()?;
        return Ok(file);
    };
    let start = Instant::now();
    while let Err(e) = file.try_lock() {
        if start.elapsed() >= limit {
            return Err(e.into());
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    Ok(file)
}

/// Another change of the configuration is not over yet.
pub(super) const BUSY: &str = "share-config-busy";

fn configure(state: &StateFiles, limit: Option<Duration>) -> Result<Applied, Refusal> {
    let _turn = turn(limit).map_err(|e| {
        let busy = e.kind() == std::io::ErrorKind::WouldBlock;
        Refusal(
            if busy { BUSY } else { "share-config-failed" },
            e.to_string(),
        )
    })?;
    let mut shares = eligible_shares(state)?;
    let left_out = leave_out(&mut shares, |path| {
        crate::apps::boundary::check_share(state, path).map(drop)
    });
    // Render share stanzas into tmpfs so reboot always starts with zero stale exports.
    super::shadow::refresh(state, &shares)?;
    super::mounts::exports(state, &mut shares)
        .map_err(|e| Refusal("share-config-failed", e.to_string()))?;
    let nfs_shares = shares.clone();
    shares.retain(smb_enabled);
    let durable = state.durable_checked()?;
    let full = configured(&shares, &durable.groups, durable.multichannel);
    let (global_part, share_stanzas) = match full.find("\n[") {
        Some(idx) => (&full[..=idx], &full[idx + 1..]),
        None => (full.as_str(), ""),
    };
    let tmp_rt = format!("{RUNTIME_SHARES_CONF}.new");
    std::fs::write(&tmp_rt, share_stanzas)
        .map_err(|e| Refusal("share-config-failed", e.to_string()))?;
    std::fs::rename(&tmp_rt, RUNTIME_SHARES_CONF)
        .map_err(|e| Refusal("share-config-failed", e.to_string()))?;

    // Unreadable names are reported and must not stop the other shares.
    let smart_names = super::smart_pools::names::taken(state).unwrap_or_default();
    let mounted =
        super::mounts::names(state).map_err(|e| Refusal("share-config-failed", e.to_string()))?;
    let known = durable.shares.iter().filter(|s| smb_enabled(s));
    let known = known.map(|s| &s.name).chain(&smart_names).chain(&mounted);
    let refusals = refusals(known.map(String::as_str));
    let mut config =
        format!("{global_part}{refusals}[global]\n\tinclude = {RUNTIME_SHARES_CONF}\n");
    let include = super::smart_pools::readiness::INCLUDE;
    let mut smart = smart_include(include);
    let temporary = format!("{SMB_CONF}.new");
    std::fs::create_dir_all("/etc/samba")
        .map_err(|e| Refusal("share-config-failed", e.to_string()))?;
    let validate = |text: &str| {
        std::fs::write(&temporary, text)
            .map_err(|e| Refusal("share-config-failed", e.to_string()))?;
        run(
            "share-config-failed",
            "testparm",
            &["-s", "--suppress-prompt", &temporary],
        )
    };
    if smart {
        let classic = config.len();
        config.push_str(&format!("[global]\n\tinclude = {include}\n"));
        if let Err(e) = validate(&config) {
            tracing::error!(error = %e.1, "Smart Pool shares not accepted by Samba");
            config.truncate(classic);
            smart = false;
        }
    }
    if !smart {
        validate(&config)?;
    }
    std::fs::rename(&temporary, SMB_CONF)
        .map_err(|e| Refusal("share-config-failed", e.to_string()))?;
    // The validated config is installed. Start Samba and set the zone
    // concurrently, keeping both inside the same configuration turn.
    let sharing = !shares.is_empty() || smart;
    let firewall = || {
        let mut rule = SMB_RETRY.lock().unwrap_or_else(|e| e.into_inner());
        *rule = smb_rule(sharing);
    };
    let discovery = std::thread::scope(|scope| {
        if std::thread::Builder::new()
            .spawn_scoped(scope, firewall)
            .is_err()
        {
            firewall();
        }
        let discovery = crate::network::discovery::refresh(sharing);
        if !sharing {
            let _ = try_run("systemctl", &["disable", "--no-reload", "smb.service"]);
            let _ = drive_samba(false);
        } else {
            if try_run("systemctl", &["is-enabled", "--quiet", "smb.service"]).is_none() {
                run(
                    "share-config-failed",
                    "systemctl",
                    &["enable", "--no-reload", "smb.service"],
                )?;
            }
            drive_samba(true)?;
            let _ = try_run("smbcontrol", &["smbd", "reload-config"]);
        }
        Ok::<_, Refusal>(discovery)
    })?;
    // Replace whole only on change: a partial write makes avahi re-announce and rename the host.
    let advertised = match avahi(&shares, smart) {
        Some(text) if std::fs::read_to_string(AVAHI_SMB).ok().as_deref() != Some(text.as_str()) => {
            let temporary = "/etc/avahi/services/.enzimos-server-smb.new";
            std::fs::write(temporary, &text).and_then(|()| std::fs::rename(temporary, AVAHI_SMB))
        }
        Some(_) => Ok(()),
        None => match std::fs::remove_file(AVAHI_SMB) {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
            result => result,
        },
    };
    if let Err(e) = &advertised {
        tracing::warn!(%e, "SMB announcement failed, will retry");
    }
    if let Err(e) = &discovery {
        tracing::warn!(%e, "Network discovery failed, will retry");
    }
    *pending() = (left_out, advertised.is_err() || discovery.is_err());
    Ok(Applied {
        smart,
        shares,
        other: super::nfs::apply(&nfs_shares),
    })
}

/// Let Samba initialize its persistent databases on a fresh installation.
/// Both local readers use the same initialization as smbd. The private
/// configuration is never installed or served. Existing state, including
/// share security descriptors, stays entirely under Samba's control.
pub fn prepare_samba_databases() {
    if [
        "/var/lib/samba/registry.tdb",
        "/var/lib/samba/share_info.tdb",
    ]
    .iter()
    .any(|p| Path::new(p).try_exists().unwrap_or(true))
    {
        return;
    }
    let Ok(mut config) = tempfile::NamedTempFile::new_in("/run") else {
        return;
    };
    // --view-all opens the descriptor database only for a named service.
    if config
        .write_all(b"[global]\nload printers = no\n[initialization]\navailable = no\npath = /run\n")
        .is_err()
    {
        return;
    }
    let Some(path) = config.path().to_str() else {
        return;
    };
    let _ = try_run("net", &["-s", path, "registry", "enumerate", "HKLM"]);
    let _ = try_run("sharesec", &["--configfile", path, "--view-all"]);
}

// systemctl waits for systemd's JobRemoved signal. This service stops
// before Samba, so shutdown must also wake an outstanding wait.
static STOP: std::sync::OnceLock<Option<std::os::fd::OwnedFd>> = std::sync::OnceLock::new();

pub(crate) fn interrupt_samba_wait() {
    if let Some(Some(fd)) = STOP.get() {
        let _ = rustix::io::write(fd, &1u64.to_ne_bytes());
    }
}

fn drive_samba(on: bool) -> Result<(), Refusal> {
    use rustix::event::{EventfdFlags, PollFd, PollFlags, Timespec, eventfd, poll};
    use rustix::process::{Pid, PidfdFlags, pidfd_open};
    let failed = || {
        Refusal(
            "share-config-failed",
            "File sharing could not be started or stopped. Try again.".into(),
        )
    };
    let stop = STOP
        .get_or_init(|| eventfd(0, EventfdFlags::CLOEXEC | EventfdFlags::NONBLOCK).ok())
        .as_ref()
        .ok_or_else(failed)?;
    if super::smart_pools::writers::cohort::stopping() {
        if !on {
            let _ = super::try_run("systemctl", &["stop", "--no-block", "smb.service"]);
        }
        return Err(failed());
    }
    let mut child = Command::new("systemctl")
        .args([if on { "start" } else { "stop" }, "smb.service"])
        .stdin(Stdio::null())
        .spawn()
        .map_err(|_| failed())?;
    let completed = pidfd_open(Pid::from_child(&child), PidfdFlags::empty()).is_ok_and(|pid| {
        let mut fds = [
            PollFd::new(&pid, PollFlags::IN),
            PollFd::new(stop, PollFlags::IN),
        ];
        poll(
            &mut fds,
            Some(&Timespec {
                tv_sec: 30,
                tv_nsec: 0,
            }),
        )
        .is_ok()
            && fds[0].revents().contains(PollFlags::IN)
    });
    if !completed {
        let _ = child.kill();
    }
    let result = child.wait().map_err(|_| failed())?;
    if !completed || !result.success() {
        return Err(failed());
    }
    let state = run(
        "share-config-failed",
        "systemctl",
        &["show", "--property=ActiveState", "--value", "smb.service"],
    )?;
    match (state.trim(), on) {
        ("active", true) | ("inactive" | "failed", false) => Ok(()),
        _ => Err(failed()),
    }
}

// Samba only checks access on share open and never revokes write access on open connections.
fn close_withdrawn(
    served: &[ShareConfig],
    now: &View,
    lowered: &[Change],
    run: impl Fn(&str, &[&str]) -> Option<String>,
) -> Result<(), Refusal> {
    if served.is_empty() && now.shares.is_empty()
        || run("systemctl", &["is-active", "--quiet", "smb.service"]).is_none()
    {
        return Ok(());
    }
    let unconfirmed = |name: &str| {
        Refusal(
            "share-config-failed",
            format!(
                "The change is saved, but open connections to {name} could not be closed. Restart the server to close them"
            ),
        )
    };
    for share in served {
        run("smbcontrol", &["smbd", "close-denied-share", &share.name])
            .ok_or_else(|| unconfirmed(&share.name))?;
    }
    let denied = |c: &Connection| {
        let named = |s: &&ShareConfig| s.name.eq_ignore_ascii_case(&c.share);
        match served.iter().find(named) {
            Some(s) => effective(s, &now.groups, &c.user).level == AccessLevel::None,
            None => now.shares.iter().any(|s| named(&s)),
        }
    };
    let mut outdated: Option<Vec<String>> = None;
    let mut left = None;
    for attempt in 0..60 {
        left = run("smbstatus", &["--json"])
            .and_then(|report| open_connections(&report))
            .map(|mut open| {
                let outdated = outdated.get_or_insert_with(|| {
                    open.iter()
                        .filter(|c| {
                            lowered
                                .iter()
                                .any(|l| l.share.eq_ignore_ascii_case(&c.share) && l.user == c.user)
                        })
                        .map(|c| c.id.clone())
                        .collect()
                });
                open.retain(|c| denied(c) || outdated.contains(&c.id));
                open
            });
        let Some(open) = &left else {
            std::thread::sleep(std::time::Duration::from_millis(100));
            continue;
        };
        if open.is_empty() {
            return Ok(());
        }
        if attempt % 10 == 0 {
            for c in open {
                // The first message also makes the process read the new
                // configuration, so a client that reconnects gets it.
                run("smbcontrol", &[&c.process, "close-denied-share", &c.share]);
                run("smbcontrol", &[&c.process, "close-share", &c.share]);
                // Samba can't finish closing a share whose folder is gone.
                // Ending the process disconnects only this client.
                if attempt >= 20 {
                    run("smbcontrol", &[&c.process, "shutdown"]);
                }
            }
        }
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
    Err(unconfirmed(
        left.as_ref()
            .and_then(|open| open.first())
            .map_or("the shares", |c| &c.share),
    ))
}

#[derive(Debug, PartialEq, Eq)]
struct Connection {
    id: String,
    process: String,
    share: String,
    user: String,
}

fn open_connections(report: &str) -> Option<Vec<Connection>> {
    let report: Value = serde_json::from_str(report).ok()?;
    let sessions = report["sessions"].as_object()?;
    report["tcons"]
        .as_object()?
        .values()
        .map(|tcon| {
            let user = sessions
                .values()
                .find(|s| s["session_id"] == tcon["session_id"])
                .and_then(|s| s["username"].as_str())
                .unwrap_or_default();
            Some(Connection {
                id: tcon["tcon_id"].as_str()?.to_owned(),
                process: tcon["server_id"]["pid"].as_str()?.to_owned(),
                share: tcon["service"].as_str()?.to_owned(),
                user: user.to_owned(),
            })
        })
        .collect()
}

/// Whether `name` is a share login this server created.
pub(super) fn is_ours(name: &str) -> Option<bool> {
    let entry = try_run("getent", &["passwd", name])?;
    Some(entry.split(':').nth(4) == Some(COMMENT))
}

pub fn logins() -> Vec<String> {
    let passwd = std::fs::read_to_string("/etc/passwd").unwrap_or_default();
    crate::config_backup::accounts(&passwd)
        .into_iter()
        .map(|(name, _)| name)
        .collect()
}

/// Creates the share login if needed and sets its Samba password. An empty
/// password removes the Samba password, so the login has no SMB access.
pub fn set_user(state: &StateFiles, name: &str, password: &str) -> Result<(), Refusal> {
    if !valid_user(name) {
        return Err(Refusal("request-invalid", "not an account name".into()));
    }
    if password.len() > 1024 || password.contains(['\n', '\r', '\0']) {
        return Err(Refusal("request-invalid", "unusable password".into()));
    }
    match is_ours(name) {
        Some(true) => {}
        Some(false) => {
            return Err(Refusal(
                "name-taken",
                format!("{name} is a system account; choose another account name"),
            ));
        }
        None => {
            let last = state
                .durable_checked()?
                .retired_uid
                .max(super::smart_pools::audit::highest_uid()?);
            let next = last.map_or(FIRST_UID, |uid| uid + 1);
            add_user(name, None, next)?;
        }
    }
    if password.is_empty() {
        // `pdbedit -L -u` fails when there is no Samba entry: nothing to do.
        if try_run("pdbedit", &["-L", "-u", name]).is_some() {
            run("user-failed", "smbpasswd", &["-x", name])?;
        }
        return end_sessions(name, try_run);
    }
    let mut child = Command::new("smbpasswd")
        .args(["-s", "-a", name])
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| Refusal("user-failed", format!("smbpasswd: {e}")))?;
    child
        .stdin
        .take()
        .expect("piped stdin")
        .write_all(format!("{password}\n{password}\n").as_bytes())
        .map_err(|e| Refusal("user-failed", e.to_string()))?;
    let output = child
        .wait_with_output()
        .map_err(|e| Refusal("user-failed", e.to_string()))?;
    if !output.status.success() {
        return Err(Refusal(
            "user-failed",
            String::from_utf8_lossy(&output.stderr).trim().to_owned(),
        ));
    }
    // Keep the Samba database private whatever smbpasswd's defaults are.
    let _ = try_run("chmod", &["0600", "/var/lib/samba/private/passdb.tdb"]);
    end_sessions(name, try_run)
}

// Samba keeps sessions open after a password change; the process itself must exit.
fn end_sessions(name: &str, run: impl Fn(&str, &[&str]) -> Option<String>) -> Result<(), Refusal> {
    if run("systemctl", &["is-active", "--quiet", "smb.service"]).is_none() {
        return Ok(());
    }
    for attempt in 0..100 {
        let open = run("smbstatus", &["--json"]).and_then(|report| {
            let report: Value = serde_json::from_str(&report).ok()?;
            Some(
                report["sessions"]
                    .as_object()?
                    .values()
                    .filter(|s| s["username"] == name)
                    .filter_map(|s| Some(s["server_id"]["pid"].as_str()?.to_owned()))
                    .collect::<Vec<_>>(),
            )
        });
        match open {
            Some(open) if open.is_empty() => return Ok(()),
            Some(open) if attempt % 10 == 0 => {
                for process in open {
                    run("smbcontrol", &[&process, "shutdown"]);
                }
            }
            _ => {}
        }
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
    Err(Refusal(
        "share-config-failed",
        format!(
            "The password is changed, but {name}'s open connections could not be closed. Try again, or restart the server to close them"
        ),
    ))
}

pub const FIRST_UID: u32 = 20000;

/// Makes the system account behind a share login, with `uid` when a
/// restore brings an account back with the id its files carry.
pub fn add_user(name: &str, uid: Option<u32>, first: u32) -> Result<(), Refusal> {
    let first = format!("UID_MIN={first}");
    let uid = uid.map(|u| u.to_string());
    let mut args = vec![
        "--no-create-home",
        "--home-dir",
        "/nonexistent",
        "--shell",
        "/usr/bin/nologin",
        "--gid",
        GROUP,
        "--comment",
        COMMENT,
        "--key",
        &first,
        "--key",
        "UID_MAX=29999",
    ];
    if let Some(uid) = &uid {
        args.extend(["--uid", uid.as_str()]);
    }
    args.push(name);
    run("user-failed", "useradd", &args).map(drop)
}

pub fn remove_user(state: &StateFiles, name: &str) -> Result<(), Refusal> {
    if !valid_user(name) || is_ours(name) == Some(false) {
        return Err(Refusal("request-invalid", "not a share login".into()));
    }
    let runtime = state.runtime();
    let uid = nix::unistd::User::from_name(name)
        .map_err(|e| Refusal("user-failed", e.to_string()))?
        .map(|user| user.uid.as_raw());
    let before = state.update_durable(|s| {
        let before = View::new(s, &runtime);
        s.retired_uid = s.retired_uid.max(uid);
        for share in &mut s.shares {
            share.access.retain(|a| a.user != name);
        }
        for group in &mut s.groups {
            group.members.retain(|m| m != name);
        }
        Ok(before)
    })?;
    state.update_runtime(|r| {
        for share in r.imports.iter_mut().flat_map(|i| i.shares.iter_mut()) {
            share.access.retain(|a| a.user != name);
        }
        Ok(())
    })?;
    let unmounted = super::mounts::remove_user(state, name)
        .map_err(|e| Refusal("share-config-failed", e.to_string()));
    let closed = apply_access(state, &before);
    if is_ours(name) == Some(true) {
        let _ = try_run("smbpasswd", &["-x", name]);
        run("user-failed", "userdel", &[name])?;
    }
    closed.and(unmounted)
}

pub(crate) fn parse_access(params: &Value) -> Result<Vec<ShareAccess>, Refusal> {
    let access: Vec<ShareAccess> =
        serde_json::from_value(params["access"].clone()).map_err(|_| {
            Refusal(
                "request-invalid",
                "access is a list of {user, level}".into(),
            )
        })?;
    for (i, entry) in access.iter().enumerate() {
        if !valid_user(&entry.user) {
            return Err(Refusal(
                "request-invalid",
                format!("{} is not an account name", entry.user),
            ));
        }
        if access[..i].iter().any(|a| a.user == entry.user) {
            return Err(Refusal(
                "request-invalid",
                format!("{} is listed twice", entry.user),
            ));
        }
    }
    Ok(access)
}

/// `groups`: absent to keep `current`, or a list of `{group, level}` naming
/// known groups. The level `none` drops the entry.
pub(crate) fn parse_groups(
    params: &Value,
    current: &[GroupAccess],
    known: &[ShareGroup],
) -> Result<Vec<GroupAccess>, Refusal> {
    let Some(entries) = params.get("groups") else {
        return Ok(current.to_vec());
    };
    let bad = || {
        Refusal(
            "request-invalid",
            "groups is a list of {group, level}".into(),
        )
    };
    let mut groups: Vec<GroupAccess> = Vec::new();
    for entry in entries.as_array().ok_or_else(bad)? {
        let id = entry["group"].as_str().ok_or_else(bad)?;
        let level: AccessLevel =
            serde_json::from_value(entry["level"].clone()).map_err(|_| bad())?;
        let level = match level {
            AccessLevel::None => continue,
            AccessLevel::Read => ShareLevel::Read,
            AccessLevel::Write => ShareLevel::Write,
        };
        if !known.iter().any(|g| g.id == id) {
            return Err(Refusal(
                "not-found",
                "One of these groups no longer exists".into(),
            ));
        }
        if groups.iter().any(|g| g.group == id) {
            return Err(Refusal("request-invalid", "a group is listed twice".into()));
        }
        groups.push(GroupAccess {
            group: id.to_owned(),
            level,
        });
    }
    Ok(groups)
}

fn put_share(durable: &mut Durable, runtime: &mut Runtime, share: ShareConfig) {
    let imported = runtime
        .imports
        .iter_mut()
        .flat_map(|i| i.shares.iter_mut())
        .find(|s| s.name == share.name);
    match imported {
        Some(current) => *current = share,
        None => {
            durable.shares.retain(|s| s.name != share.name);
            durable.shares.push(share);
            durable.shares.sort_by(|a, b| a.name.cmp(&b.name));
        }
    }
}

fn planned_share(plan: &Value) -> Result<ShareConfig, Refusal> {
    serde_json::from_value(plan["share"].clone())
        .map_err(|e| Refusal("plan-invalid", e.to_string()))
}

fn reviewed_share(
    mut plan: Value,
    share: &ShareConfig,
    durable: &Durable,
    runtime: &Runtime,
) -> Value {
    let before = View::new(durable, runtime);
    let was_public = before
        .shares
        .iter()
        .find(|s| s.name == share.name)
        .is_some_and(|s| s.guest.is_some());
    let (mut next, mut next_runtime) = (durable.clone(), runtime.clone());
    put_share(&mut next, &mut next_runtime, share.clone());
    let after = View::new(&next, &next_runtime);
    plan["share"] = json!(share);
    plan["effective"] = json!(named(share, &after.groups));
    plan["requiresSignIn"] = json!(was_public && share.guest.is_none());
    plan["accessChanges"] = json!(changes(&before, &after, &logins()));
    plan["basis"] = json!(before.digest());
    plan
}

/// `share-set`: `{name, dataset, access, groups, guest}` creates or changes a
/// share of a dataset; without `dataset` it changes who may read an imported
/// share. Without `groups` or `guest` those settings stay as they are.
pub struct ShareSet {
    pub state: StateFiles,
}

// NFS maps writers to the share group. A default ACL lets the server apply the
// requested mode before the client's umask takes group write away.
fn inherit_group(dir: &std::fs::File) -> Result<(), Refusal> {
    use rustix::{fs, io::Errno};
    let key = "system.posix_acl_default";
    let failed = |e: Errno| {
        Refusal(
            "share-config-failed",
            format!("Cannot set inherited folder permissions: {e}"),
        )
    };
    let unsupported = || {
        tracing::warn!(
            "Default ACLs unavailable. Group write depends on the NFS client’s creation mode."
        );
        Ok(())
    };
    match fs::fgetxattr(dir, key, &mut [0u8; 1][..]) {
        Ok(_) | Err(Errno::RANGE) => return Ok(()),
        Err(Errno::NOTSUP) => return unsupported(),
        Err(Errno::NODATA) => {}
        Err(e) => return Err(failed(e)),
    }
    // Linux POSIX ACL xattr, version 2. Owner and group rwx, others none.
    let mut acl = 2u32.to_le_bytes().to_vec();
    for (tag, mode) in [(1u16, 7u16), (4, 7), (32, 0)] {
        acl.extend(tag.to_le_bytes());
        acl.extend(mode.to_le_bytes());
        acl.extend(u32::MAX.to_le_bytes());
    }
    match fs::fsetxattr(dir, key, &acl, fs::XattrFlags::CREATE) {
        Err(Errno::NOTSUP) => unsupported(),
        result => result.map_err(failed),
    }
}

impl Provider for ShareSet {
    fn name(&self) -> &'static str {
        "share-set"
    }

    fn plan(&self, params: &Value) -> Result<Value, Refusal> {
        let name = param_str(params, "name")?;
        if super::mounts::reserved(&self.state, name) {
            return Err(Refusal("name-taken", "Mount name already used".into()));
        }
        check_free(&self.state, name)?;
        crate::apps::custom::check_storage(None, Some(name))?;
        if !valid_share_name(name) {
            return Err(Refusal(
                "request-invalid",
                "avoid reserved Samba sections; share names are lowercase letters, digits, - and _"
                    .into(),
            ));
        }
        let access = parse_access(params)?;
        let nfs = parse_nfs(params)?;
        let time_machine = parse_time_machine(params)?;
        let durable = self.state.durable_checked()?;
        let runtime = self.state.runtime();
        let imported = runtime
            .imports
            .iter()
            .flat_map(|i| &i.shares)
            .find(|s| s.name == name);
        let current = imported.or_else(|| durable.shares.iter().find(|s| s.name == name));
        if params["createOnly"] == true && current.is_some() {
            return Err(Refusal(
                "name-taken",
                format!("A share named {name} already exists. Choose another name."),
            ));
        }
        let guest = match (params.get("guest"), current) {
            (None, Some(current)) => current.guest,
            _ => parse_guest(params)?,
        };
        let groups = parse_groups(
            params,
            current.map_or(&[], |c| c.groups.as_slice()),
            &durable.groups,
        )?;
        let unchanged = match (current, params.get("expectedGuest")) {
            (Some(c), Some(level)) => {
                params["expectedAccess"] == json!(c.access)
                    && params["expectedGroups"] == json!(c.groups)
                    && level == &json!(c.guest)
            }
            (None, Some(_)) => false,
            (Some(c), None) => {
                guest == c.guest
                    && c.access.iter().all(|e| access.contains(e))
                    && c.groups.iter().all(|g| groups.contains(g))
            }
            (None, None) => true,
        };
        if !unchanged {
            return Err(Refusal(
                "share-changed",
                "This share was changed somewhere else. Reload and try again.".into(),
            ));
        }
        let expected = &params["expectedAccounts"];
        for entry in &access {
            if !current.is_some_and(|c| c.access.contains(entry))
                && !expected[&entry.user].is_string()
            {
                return Err(Refusal(
                    "account-changed",
                    "Reload and select the account again.".into(),
                ));
            }
        }
        check_entries(guest, &access, &groups, nfs.as_ref(), current)?;
        if let Some(imported) = imported {
            crate::apps::Apps::system(self.state.clone())
                .check_bindings(Some((name, Some(&imported.path))), None)?;
            if access.iter().any(|a| a.level == AccessLevel::Write)
                || groups.iter().any(|g| g.level == ShareLevel::Write)
                || guest == Some(ShareLevel::Write)
            {
                return Err(Refusal("read-only", "imported storage is read-only".into()));
            }
            if nfs.is_some() || time_machine.is_some() {
                return Err(Refusal(
                    "request-invalid",
                    "imported storage is shared read-only over SMB only".into(),
                ));
            }
            let share = ShareConfig {
                access,
                groups,
                guest,
                ..imported.clone()
            };
            return Ok(reviewed_share(
                json!({ "name": name, "path": share.path, "readOnly": true, "guest": guest, "expectedAccounts": expected }),
                &share,
                &durable,
                &runtime,
            ));
        }
        let dataset = param_str(params, "dataset")?;
        if enzimos_server_vms::names::is_reserved_dataset(dataset) {
            return Err(Refusal(
                "dataset-reserved",
                format!("{dataset} holds virtual machines and cannot be shared"),
            ));
        }
        let (pool, _) = dataset
            .split_once('/')
            .ok_or_else(|| Refusal("request-invalid", "dataset is pool/name".into()))?;
        self.state.require_open(dataset)?;
        require_shown(&durable, dataset)?;
        crate::apps::Apps::system(self.state.clone())
            .check_bindings(Some((name, Some(&format!("{POOL_ROOT}/{dataset}")))), None)?;
        let managed = durable
            .pools
            .iter()
            .find(|p| p.name == pool)
            .ok_or_else(|| Refusal("pool-not-found", pool.to_owned()))?;
        // An adopted array's datasets are its top-level folders.
        let known = managed.datasets.iter().any(|d| d == dataset)
            || (managed.kind == enzimos_server_protocol::PoolKind::Array
                && super::array::folders(pool).iter().any(|d| d == dataset))
            || super::cache::has_folder(managed, dataset)
            || super::adopt::folders(&durable, managed, &managed.datasets)
                .iter()
                .any(|d| d == dataset)
            || try_run("zfs", &["list", "-H", "-o", "name", dataset])
                .is_some_and(|o| o.trim() == dataset);
        if !known {
            return Err(Refusal("dataset-not-found", dataset.to_owned()));
        }
        crate::apps::boundary::check_share(
            &self.state,
            Path::new(POOL_ROOT).join(dataset).as_path(),
        )?;
        if let Some(other) = durable
            .shares
            .iter()
            .find(|s| s.name != name && s.source == dataset)
        {
            return Err(Refusal(
                "already-shared",
                format!("{dataset} is shared as {}", other.name),
            ));
        }
        let previous = durable.shares.iter().find(|s| s.name == name);
        let recycled = previous.map_or(0, |s| s.recycle_days);
        let share = ShareConfig {
            name: name.to_owned(),
            path: format!("{POOL_ROOT}/{dataset}"),
            source: dataset.to_owned(),
            read_only: false,
            access,
            groups,
            nfs,
            time_machine,
            previous_versions: Some(match params.get("previousVersions") {
                Some(Value::Bool(value)) => *value,
                None => previous.and_then(|s| s.previous_versions).unwrap_or(true),
                _ => {
                    return Err(Refusal(
                        "request-invalid",
                        "previousVersions must be boolean".into(),
                    ));
                }
            }),
            recycle_days: days(params, recycled)?,
            guest,
            folder: super::adopt::folders(&durable, managed, &managed.datasets)
                .iter()
                .any(|f| f == dataset),
        };
        Ok(reviewed_share(
            json!({
                "name": name,
                "path": share.path,
                "readOnly": false,
                "recycleDays": (share.recycle_days != recycled).then_some(share.recycle_days),
                "guest": guest,
                "replaces": previous.map(|s| &s.source),
                "expectedAccounts": expected,
            }),
            &share,
            &durable,
            &runtime,
        ))
    }

    fn run(&self, plan: Value, progress: ProgressFn) -> RunFuture {
        let state = self.state.clone();
        Box::pin(async move {
            tokio::task::spawn_blocking(move || {
                let name = param_str(&plan, "name")?.to_owned();
                let _guard = crate::apps::custom::storage_guard()?;
                check_free(&state, &name)?;
                crate::apps::custom::check_storage(None, Some(&name))?;
                crate::apps::Apps::system(state.clone()).check_bindings(Some((&name,Some(param_str(&plan,"path")?))),None)?;
                let share = planned_share(&plan)?;
                if share.name != name {
                    return Err(Refusal("plan-invalid", name));
                }
                for entry in &share.access {
                    if is_ours(&entry.user) != Some(true) {
                        return Err(Refusal(
                            "user-not-found",
                            format!("{} has no share login yet", entry.user),
                        ));
                    }
                }
                progress("configuring");
                let before = if plan["readOnly"] == true {
                    let mut durable = state.durable_checked()?;
                    let _name = reserve(&state, &name)?;
                    state.update_runtime(|r| {
                        let before = View::new(&durable, r);
                        before.require_reviewed(&plan)?;
                        put_share(&mut durable, r, share.clone());
                        Ok(before)
                    })?
                } else {
                    let source = share.source.clone();
                    state.require_open(&source)?;
                    let path = format!("{POOL_ROOT}/{source}");
                    if !valid_dataset(&source) || share.path != path {
                        return Err(Refusal("plan-invalid", source));
                    }
                    let mut runtime = state.runtime();
                    let durable = state.durable_checked()?;
                    View::new(&durable, &runtime).require_reviewed(&plan)?;
                    require_shown(&durable, &source)?;
                    let (fd, _) = crate::apps::boundary::check_share(&state, Path::new(&path))?;
                    let group = nix::unistd::Group::from_name(GROUP)
                        .ok()
                        .flatten()
                        .ok_or_else(|| {
                            Refusal("share-config-failed", "Missing share group".into())
                        })?;
                    if share.recycle_days > 0 {
                        recycle_root(&fd,Some(group.gid.as_raw())).map_err(|e|Refusal("share-config-failed",format!("Cannot prepare .recycle. Move any existing unmanaged folder first. {e}")))?;
                    }
                    nix::unistd::fchown(&fd, None, Some(group.gid))
                        .and_then(|_| {
                            nix::sys::stat::fchmod(
                                &fd,
                                nix::sys::stat::Mode::from_bits_truncate(0o2770),
                            )
                        })
                        .map_err(|e| Refusal("share-config-failed", e.to_string()))?;
                    if share.nfs.as_ref().is_some_and(|export| !export.read_only) {
                        inherit_group(&fd)?;
                    }
                    let _name = reserve(&state, &name)?;
                    state.update_durable(|s| {
                        let before = View::new(s, &runtime);
                        before.require_reviewed(&plan)?;
                        put_share(s, &mut runtime, share.clone());
                        Ok(before)
                    })?
                };
                apply_access(&state, &before)?;
                Ok(json!({ "share": name }))
            })
            .await
            .map_err(|e| Refusal("internal", e.to_string()))?
        })
    }
}

/// `guest`: absent or null for none, `read` or `write`.
pub(crate) fn parse_guest(params: &Value) -> Result<Option<ShareLevel>, Refusal> {
    if params["guest"].is_null() {
        return Ok(None);
    }
    serde_json::from_value(params["guest"].clone())
        .map(Some)
        .map_err(|_| Refusal("request-invalid", "guest is read or write".into()))
}

/// `timeMachine`: absent or null, or `{maxBytes}` (null for no limit, else at
/// least 10 GB).
pub(crate) fn parse_time_machine(
    params: &Value,
) -> Result<Option<enzimos_server_protocol::TimeMachine>, Refusal> {
    if params["timeMachine"].is_null() {
        return Ok(None);
    }
    let tm: enzimos_server_protocol::TimeMachine =
        serde_json::from_value(params["timeMachine"].clone())
            .map_err(|_| Refusal("request-invalid", "timeMachine is {maxBytes}".into()))?;
    if tm.max_bytes.is_some_and(|m| m < 10_000_000_000) {
        return Err(Refusal(
            "request-invalid",
            "a Time Machine limit is at least 10 GB".into(),
        ));
    }
    Ok(Some(tm))
}

/// `nfs`: absent or null for SMB only, or `{clients, readOnly}`.
pub(crate) fn parse_nfs(
    params: &Value,
) -> Result<Option<enzimos_server_protocol::NfsExport>, Refusal> {
    if params["nfs"].is_null() {
        return Ok(None);
    }
    let export: enzimos_server_protocol::NfsExport = serde_json::from_value(params["nfs"].clone())
        .map_err(|_| Refusal("request-invalid", "nfs is {clients, readOnly}".into()))?;
    super::nfs::check(&export)?;
    Ok(Some(export))
}

/// `pool/name`, or `pool/Folder` of an adopted array, whose folders keep the
/// names they had in Unraid.
pub(crate) fn valid_dataset(dataset: &str) -> bool {
    dataset
        .split_once('/')
        .is_some_and(|(p, d)| valid_name(p) && (valid_name(d) || super::array::folder_name(d)))
}

/// `share-remove`: `{name}`. Stops sharing a dataset; its files stay.
pub struct ShareRemove {
    pub state: StateFiles,
}

impl Provider for ShareRemove {
    fn name(&self) -> &'static str {
        "share-remove"
    }

    fn plan(&self, params: &Value) -> Result<Value, Refusal> {
        let name = param_str(params, "name")?;
        if super::mounts::reserved(&self.state, name) {
            return Err(Refusal("name-taken", "Mount name already used".into()));
        }
        crate::apps::custom::check_storage(None, Some(name))?;
        let share = self
            .state
            .durable()
            .shares
            .into_iter()
            .find(|s| s.name == name)
            .ok_or_else(|| Refusal("not-found", format!("no share named {name}")))?;
        self.state.require_unlocked(&share.source)?;
        crate::apps::Apps::system(self.state.clone()).check_bindings(Some((name, None)), None)?;
        Ok(
            json!({ "name": name, "source": share.source, "keeps": "The files stay in the dataset." }),
        )
    }

    fn run(&self, plan: Value, _progress: ProgressFn) -> RunFuture {
        let state = self.state.clone();
        Box::pin(async move {
            tokio::task::spawn_blocking(move || {
                let name = param_str(&plan, "name")?.to_owned();
                let _guard = crate::apps::custom::storage_guard()?;
                crate::apps::custom::check_storage(None, Some(&name))?;
                crate::apps::Apps::system(state.clone())
                    .check_bindings(Some((&name, None)), None)?;
                state.update_durable(|s| {
                    let source = param_str(&plan, "source")?;
                    state.require_unlocked(source)?;
                    if !s
                        .shares
                        .iter()
                        .any(|x| x.name == name && x.source == source)
                    {
                        return Err(Refusal(
                            "plan-invalid",
                            "Share changed. Review it again".into(),
                        ));
                    }
                    s.shares.retain(|x| x.name != name);
                    Ok(())
                })?;
                let applied = apply_removal(&state);
                let _ = try_run("smbcontrol", &["smbd", "close-share", &name]);
                applied?;
                Ok(json!({ "removed": name }))
            })
            .await
            .map_err(|e| Refusal("internal", e.to_string()))?
        })
    }
}

pub fn list(state: &StateFiles) -> Vec<Share> {
    let View { shares, groups } = View::new(&state.durable(), &state.runtime());
    let logins = logins();
    described(shares, &groups, &logins)
}

/// A share that can be opened now, and how.
#[derive(serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Served {
    #[serde(flatten)]
    share: Share,
    /// Samba offers it to who signs in with a share password.
    over_network: bool,
    /// The file browser shows it, which needs only the account.
    in_files: bool,
}

/// What Samba, the NFS server and the file browser offer now, with the network folders and
/// disks passed on. Fails if any of it can't be read, so that nobody takes a folder for closed.
pub(super) fn served(state: &StateFiles) -> Result<Vec<Served>, Refusal> {
    let unread = |e: std::io::Error| Refusal("share-config-failed", e.to_string());
    let runs = |unit: &str| {
        let said = Command::new("systemctl").args(["is-active", unit]).output();
        let said = said.map_err(unread)?;
        match String::from_utf8_lossy(&said.stdout).trim() {
            "active" | "reloading" => Ok(true),
            "inactive" | "failed" | "activating" | "deactivating" => Ok(false),
            _ => Err(Refusal(
                "share-config-failed",
                format!("the state of {unit} is unknown"),
            )),
        }
    };
    let read = |unit: &str, path: &str| {
        if runs(unit)? {
            std::fs::read_to_string(path).map_err(unread)
        } else {
            Ok(String::new())
        }
    };
    let smb = read("smb.service", RUNTIME_SHARES_CONF)?;
    let nfs = read("nfsv4-server.service", super::nfs::RUNTIME_EXPORTS)?;
    let passwd = std::fs::read_to_string("/etc/passwd").map_err(unread)?;
    let logins = crate::config_backup::accounts(&passwd);
    let logins: Vec<_> = logins.into_iter().map(|(name, _)| name).collect();
    let mut shares = eligible_shares(state)?;
    let own = shares.len();
    super::mounts::exports(state, &mut shares)
        .map_err(|e| Refusal("share-config-failed", e.to_string()))?;
    let shares = described(shares, &state.durable_checked()?.groups, &logins);
    let shares = shares.into_iter().enumerate().map(|(at, mut share)| {
        let (section, export) = (format!("[{}]", share.name), format!("\"{}\" ", share.path));
        if !nfs.lines().any(|line| line.starts_with(&export)) {
            share.nfs = None;
        }
        Served {
            over_network: smb.lines().any(|line| line == section),
            in_files: at < own,
            share,
        }
    });
    Ok(shares
        .filter(|one| one.over_network || one.in_files || one.share.nfs.is_some())
        .collect())
}

fn described(shares: Vec<ShareConfig>, groups: &[ShareGroup], logins: &[String]) -> Vec<Share> {
    shares
        .into_iter()
        .map(|c| Share {
            effective: logins
                .iter()
                .map(|user| effective(&c, groups, user))
                .collect(),
            name: c.name,
            path: c.path,
            source: c.source,
            read_only: c.read_only,
            access: c.access,
            groups: c.groups,
            nfs: c.nfs,
            time_machine: c.time_machine,
            previous_versions: c.previous_versions.unwrap_or(true),
            recycle_days: c.recycle_days,
            guest: c.guest,
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_closed_pools_folder_on_the_system_disk_is_not_shared() {
        let root = |at: &Path| at == Path::new("/");
        let open = |at: &Path| root(at) || at == Path::new("/srv/pools/tank");
        assert!(left_behind(root, "/srv/pools/tank/films"));
        assert!(!left_behind(open, "/srv/pools/tank/films"));
        assert!(left_behind(open, "/srv/pools/tank2/films"));
    }

    #[test]
    fn external_mounts_never_force_root_or_enable_smb_without_a_login() {
        let mut disk = share("travel", true, &[("anna", AccessLevel::Read)]);
        disk.source = "mount:travel".into();
        disk.previous_versions = Some(false);
        assert!(smb_enabled(&disk));
        let config = render(std::slice::from_ref(&disk), &[]);
        assert!(config.contains("valid users = anna"));
        assert!(!config.contains("force user = root"));
        assert!(!config.contains("write list"));
        disk.access.clear();
        assert!(!smb_enabled(&disk));
    }

    fn share(name: &str, read_only: bool, access: &[(&str, AccessLevel)]) -> ShareConfig {
        ShareConfig {
            name: name.into(),
            path: format!("/srv/pools/tank/{name}"),
            source: format!("tank/{name}"),
            read_only,
            nfs: None,
            time_machine: None,
            previous_versions: None,
            recycle_days: 0,
            guest: None,
            groups: vec![],
            access: access
                .iter()
                .map(|(u, l)| ShareAccess {
                    user: (*u).into(),
                    level: *l,
                })
                .collect(),
            folder: false,
        }
    }

    #[test]
    fn a_pool_that_is_open_read_only_is_shared_read_only() {
        let temp = tempfile::tempdir().unwrap();
        let state = StateFiles::new(temp.path().join("durable"), temp.path().join("runtime"));
        state
            .update_durable(|s| {
                s.shares = vec![share("films", false, &[("anna", AccessLevel::Write)])];
                Ok(())
            })
            .unwrap();
        let shared = |reason: &str| {
            state
                .update_runtime(|r| {
                    r.locked_pools.insert("tank".into(), reason.into());
                    Ok(())
                })
                .unwrap();
            eligible_shares(&state).unwrap()
        };
        let config = render(&shared(super::super::mirror::READ_ONLY), &[]);
        assert!(config.contains("[films]") && !config.contains("write list"));
        assert!(state.require_unlocked("tank/films").is_err());
        assert!(shared("rebuilding").is_empty());
    }

    #[test]
    fn recycle_never_adopts_an_existing_directory_or_link() {
        let temp = tempfile::tempdir().unwrap();
        let base = std::fs::File::open(temp.path()).unwrap();
        let existing = temp.path().join(".recycle");
        std::fs::create_dir(&existing).unwrap();
        std::fs::write(existing.join("keep"), "existing file").unwrap();
        assert!(recycle_root(&base, Some(0)).is_err());
        assert!(recycle_root(&base, None).is_err());
        std::fs::rename(&existing, temp.path().join("outside")).unwrap();
        std::os::unix::fs::symlink("outside", existing).unwrap();
        assert!(recycle_root(&base, Some(0)).is_err());
        assert_eq!(
            std::fs::read_to_string(temp.path().join("outside/keep")).unwrap(),
            "existing file"
        );
    }
    #[test]
    fn recycle_composes_with_shadow_and_is_bounded() {
        let mut s = share("docs", false, &[]);
        s.recycle_days = 10;
        let cfg = configured(&[s], &[], true);
        assert!(cfg.contains("server multi channel support = yes"));
        assert!(cfg.contains("shadow_copy2 recycle"));
        assert!(days(&json!({"recycleDays":366}), 0).is_err());
        assert_eq!(days(&json!({}), 14).unwrap(), 14);
    }

    #[test]
    fn previous_versions_are_optional_and_keep_apple_extensions() {
        let mut s = share("docs", false, &[("reader", AccessLevel::Read)]);
        assert!(render(&[s.clone()], &[]).contains("vfs objects = enzim_list shadow_copy2\n"));
        s.time_machine = Some(enzimos_server_protocol::TimeMachine { max_bytes: None });
        assert!(render(&[s.clone()], &[]).contains("catia fruit streams_xattr shadow_copy2"));
        s.previous_versions = Some(false);
        assert!(!render(&[s], &[]).contains("shadow_copy2"));
        assert!(!render(&[share("import", true, &[])], &[]).contains("shadow_copy2"));
    }
    #[test]
    fn time_machine_turns_on_apple_extensions_and_advertises_the_share() {
        let plain = vec![share("media", false, &[("anna", AccessLevel::Write)])];
        assert!(render(&plain, &[]).contains("\tvfs objects = enzim_list\n"));
        let avahi_plain = avahi(&plain, false).unwrap();
        assert!(avahi_plain.contains("<type>_smb._tcp</type><port>445</port>"));
        assert!(!avahi_plain.contains("_adisk"));
        assert_eq!(avahi(&[], false), None);
        assert_eq!(avahi(&[], true), Some(avahi_plain.clone()));

        let mut backups = share("macs", false, &[("anna", AccessLevel::Write)]);
        backups.time_machine = Some(enzimos_server_protocol::TimeMachine {
            max_bytes: Some(500 << 30),
        });
        let shares = vec![plain[0].clone(), backups];
        let conf = render(&shares, &[]);
        assert!(conf.contains("\tvfs objects = enzim_list catia fruit streams_xattr\n"));
        assert!(conf.contains("\tmulticast dns register = no\n"));
        let macs = conf.split("[macs]").nth(1).unwrap();
        assert!(macs.contains("\tfruit:time machine = yes\n"));
        assert!(macs.contains(&format!(
            "\tfruit:time machine max size = {}\n",
            500u64 << 30
        )));
        let media = conf
            .split("[media]")
            .nth(1)
            .unwrap()
            .split("[macs]")
            .next()
            .unwrap();
        assert!(!media.contains("time machine"));
        let limit = |bytes: u64| parse_time_machine(&json!({"timeMachine": {"maxBytes": bytes}}));
        assert!(limit(10_000_000_000).is_ok());
        assert!(limit(9_999_999_999).is_err());
        let avahi = avahi(&shares, false).unwrap();
        assert!(avahi.contains("<txt-record>dk0=adVN=macs,adVF=0x82</txt-record>"));
        assert!(avahi.contains("<txt-record>sys=waMa=0,adVF=0x100</txt-record>"));
        assert!(avahi.contains("model=TimeCapsule8,119"));
    }

    #[test]
    fn anyone_reads_or_writes_only_the_shares_that_let_them_in() {
        let mut open = share("public", false, &[("anna", AccessLevel::Write)]);
        open.guest = Some(ShareLevel::Write);
        let mut looking = share("photos", false, &[]);
        looking.guest = Some(ShareLevel::Read);
        // Imported storage stays read-only for guests too.
        let mut imported = share("old", true, &[]);
        imported.guest = Some(ShareLevel::Write);
        let closed = share("private", false, &[("anna", AccessLevel::Write)]);
        let conf = render(&[open, looking, imported, closed], &[]);
        assert!(conf.contains("map to guest = Bad User\n\tguest account = enzimos-guest"));
        assert_eq!(conf.matches("map to guest =").count(), 1);
        assert!(conf.contains("server signing = mandatory"));
        let section = |name: &str| {
            let start = conf.find(&format!("[{name}]")).unwrap();
            conf[start..].split("\n[").next().unwrap().to_owned()
        };
        let public = section("public");
        // Signed-in accounts not on the list get at least anyone's access.
        assert!(public.contains("valid users = anna enzimos-guest @enzimos-shares"));
        assert!(public.contains("write list = anna enzimos-guest @enzimos-shares"));
        assert!(public.contains("guest ok = yes"));
        let photos = section("photos");
        assert!(photos.contains("valid users = enzimos-guest @enzimos-shares"));
        assert!(!photos.contains("write list"));
        assert!(photos.contains("guest ok = yes"));
        assert!(!section("old").contains("write list"));
        let private = section("private");
        assert!(private.contains("guest ok = no"));
        assert!(!private.contains("enzimos-guest") && !private.contains("@enzimos-shares"));
    }

    #[test]
    fn groups_expand_to_members_and_a_denied_member_is_left_out() {
        let groups = [ShareGroup {
            id: "g1".into(),
            name: "Family Members".into(),
            members: vec!["anna".into(), "ben".into(), "carla".into()],
        }];
        let mut photos = share(
            "photos",
            false,
            &[("ben", AccessLevel::None), ("carla", AccessLevel::Read)],
        );
        photos.groups = vec![GroupAccess {
            group: "g1".into(),
            level: ShareLevel::Write,
        }];
        let conf = render(std::slice::from_ref(&photos), &groups);
        assert!(conf.contains("\tvalid users = carla anna\n"));
        assert!(conf.contains("\twrite list = anna\n"));
        assert!(conf.contains("\tguest ok = no\n"));
        assert!(!conf.contains("Bad User"));

        let conf = render(&[photos], &[]);
        assert!(conf.contains("\tvalid users = carla\n"));
    }

    #[test]
    fn a_review_lists_the_access_groups_and_own_entries_give() {
        let mut team = share(
            "team",
            false,
            &[("anna", AccessLevel::Write), ("ben", AccessLevel::None)],
        );
        team.groups = vec![GroupAccess {
            group: "g1".into(),
            level: ShareLevel::Read,
        }];
        let durable = Durable {
            groups: vec![ShareGroup {
                id: "g1".into(),
                name: "Family".into(),
                members: vec!["ben".into(), "clara".into()],
            }],
            ..Durable::default()
        };
        let plan = reviewed_share(json!({}), &team, &durable, &Runtime::default());
        let listed: Vec<_> = plan["effective"]
            .as_array()
            .unwrap()
            .iter()
            .map(|e| (e["user"].as_str().unwrap(), e["level"].as_str().unwrap()))
            .collect();
        assert_eq!(
            listed,
            [("anna", "write"), ("ben", "none"), ("clara", "read")]
        );
    }

    #[test]
    fn a_contradictory_share_never_turns_on_guests() {
        let mut closed = share("private", false, &[("ben", AccessLevel::None)]);
        closed.guest = Some(ShareLevel::Write);
        let conf = render(&[closed], &[]);
        assert!(conf.contains("map to guest = never"));
        assert!(conf.contains("guest ok = no"));
        assert!(conf.contains("valid users = @nobody-has-access"));
        assert!(!conf.contains(GUEST));
    }

    fn withdraw(
        level: AccessLevel,
        lowered: &[Change],
        open: &[(&str, &str)],
        reachable: bool,
        served: bool,
    ) -> (bool, Vec<String>) {
        use std::cell::RefCell;
        let media = share("media", false, &[("anna", level)]);
        let now = View {
            shares: vec![media.clone()],
            groups: vec![],
        };
        let served = if served { vec![media] } else { vec![] };
        let open = RefCell::new(open.to_vec());
        let report = || {
            let by_id = |entry: &dyn Fn(&str, &str) -> Value| {
                let open = open.borrow();
                let entries = open.iter().map(|(id, u)| ((*id).to_owned(), entry(id, u)));
                entries.collect::<serde_json::Map<_, _>>()
            };
            json!({
                "sessions": by_id(&|id, user| json!({ "session_id": id, "username": user })),
                "tcons": by_id(&|id, _| json!({
                    "session_id": id, "tcon_id": id, "service": "media", "server_id": { "pid": id },
                })),
            })
            .to_string()
        };
        let result = close_withdrawn(&served, &now, lowered, |program, args| {
            match (program, args) {
                ("systemctl", _) => Some(String::new()),
                ("smbcontrol", [process, "shutdown"]) => {
                    open.borrow_mut().retain(|(id, _)| id != process);
                    Some(String::new())
                }
                ("smbcontrol", [process, verb, _]) => {
                    if *verb == "close-share" && !served.is_empty() {
                        assert_ne!(*process, "smbd", "other people stay connected");
                        open.borrow_mut().retain(|(id, _)| id != process);
                    }
                    reachable.then(String::new)
                }
                ("smbstatus", _) => Some(report()),
                _ => None,
            }
        });
        let left = open.into_inner();
        (
            result.is_ok(),
            left.iter().map(|(id, _)| (*id).to_owned()).collect(),
        )
    }

    #[test]
    fn connections_that_lost_access_are_closed_and_confirmed() {
        let open = [("1", "anna"), ("2", "ben"), ("3", GUEST)];
        let kept = vec!["1".to_owned()];
        assert_eq!(
            withdraw(AccessLevel::Write, &[], &open, true, true),
            (true, kept)
        );
        assert!(!withdraw(AccessLevel::Write, &[], &open, false, true).0);
        assert_eq!(open_connections("{}"), None);
    }

    #[test]
    fn a_new_password_ends_only_that_logins_sessions() {
        let open = std::cell::RefCell::new(vec![("1", "anna"), ("2", "ben")]);
        end_sessions("anna", |program, args| match (program, args) {
            ("smbcontrol", [process, "shutdown"]) => {
                open.borrow_mut().retain(|(pid, _)| pid != process);
                Some(String::new())
            }
            ("smbstatus", _) => {
                let sessions = open
                    .borrow()
                    .iter()
                    .map(|(pid, user)| {
                        (
                            (*pid).to_owned(),
                            json!({"username": user, "server_id": {"pid": pid}}),
                        )
                    })
                    .collect::<serde_json::Map<_, _>>();
                Some(json!({ "sessions": sessions }).to_string())
            }
            _ => Some(String::new()),
        })
        .unwrap();
        assert_eq!(*open.borrow(), [("2", "ben")]);
    }

    #[test]
    fn a_share_with_a_missing_folder_is_left_out_and_its_connections_closed() {
        let mut shares = vec![
            share("gone", false, &[("anna", AccessLevel::Write)]),
            share("media", false, &[("anna", AccessLevel::Write)]),
        ];
        let gone = PathBuf::from(&shares[0].path);
        let left_out = leave_out(&mut shares, |path| {
            if path == gone {
                return Err(Refusal("app-storage", String::new()));
            }
            Ok(())
        });
        assert_eq!(left_out, [gone]);
        assert_eq!(shares.len(), 1);
        assert_eq!(shares[0].name, "media");
        let open = [("1", "anna")];
        assert_eq!(
            withdraw(AccessLevel::Write, &[], &open, true, false),
            (true, vec![])
        );
    }

    #[test]
    fn a_connection_opened_for_writing_is_closed_when_its_user_may_only_read() {
        let lowered = [Change {
            user: "anna".into(),
            share: "media".into(),
            from: AccessLevel::Write,
            to: AccessLevel::Read,
        }];
        let open = [("1", "anna")];
        assert_eq!(
            withdraw(AccessLevel::Read, &lowered, &open, true, true),
            (true, vec![])
        );
        assert_eq!(
            withdraw(AccessLevel::Read, &[], &open, true, true),
            (true, vec!["1".to_owned()])
        );
    }

    #[test]
    fn group_entries_name_known_groups_once() {
        let known = [ShareGroup {
            id: "g1".into(),
            name: "Family".into(),
            members: vec![],
        }];
        let current = [GroupAccess {
            group: "g1".into(),
            level: ShareLevel::Read,
        }];
        let parse = |groups: Value| parse_groups(&json!({ "groups": groups }), &current, &known);
        assert_eq!(parse_groups(&json!({}), &current, &known).unwrap(), current);
        assert_eq!(
            parse(json!([{ "group": "g1", "level": "write" }])).unwrap()[0].level,
            ShareLevel::Write
        );
        assert!(
            parse(json!([{ "group": "g1", "level": "none" }]))
                .unwrap()
                .is_empty()
        );
        assert!(parse(json!([{ "group": "g2", "level": "read" }])).is_err());
        assert!(parse(json!([{ "group": "g1", "level": "admin" }])).is_err());
        let twice =
            json!([{ "group": "g1", "level": "read" }, { "group": "g1", "level": "write" }]);
        assert!(parse(twice).is_err());
        assert!(parse(Value::Null).is_err());
    }

    #[test]
    fn reserved_sections_never_render() {
        for name in ["global", "homes", "Printers", "print$", "IPC$"] {
            assert!(!valid_share_name(name));
            assert_eq!(render(&[share(name, false, &[])], &[]), render(&[], &[]));
        }
    }

    #[test]
    fn an_open_share_replaces_everything_that_refuses_a_closed_one() {
        let open = render(&[share("docs", true, &[])], &[]);
        for line in refusals(["docs"]).lines().skip(1) {
            let key = line.split_once(" = ").unwrap().0;
            assert!(open.contains(&format!("{key} = ")), "{key}");
        }
    }

    #[test]
    fn global_settings_require_signing_and_refuse_guests() {
        let conf = render(&[], &[]);
        for line in [
            "server signing = mandatory",
            "server min protocol = SMB3_00",
            "map to guest = never",
            "restrict anonymous = 2",
            "disable netbios = yes",
        ] {
            assert!(conf.contains(line), "{line}");
        }
    }

    #[test]
    fn per_user_access() {
        let conf = render(
            &[
                share(
                    "media",
                    false,
                    &[("anna", AccessLevel::Write), ("ben", AccessLevel::Read)],
                ),
                share("empty", false, &[]),
                share("old", true, &[("anna", AccessLevel::Read)]),
            ],
            &[],
        );
        let section = |name: &str| {
            let start = conf.find(&format!("[{name}]")).unwrap();
            let rest = &conf[start + 1..];
            rest[..rest.find("\n[").unwrap_or(rest.len())].to_owned()
        };
        let media = section("media");
        assert!(media.contains("valid users = anna ben"));
        assert!(media.contains("write list = anna"));
        assert!(media.contains("read only = yes"));
        assert!(!section("empty").contains("valid users = \n"));
        assert!(section("empty").contains("valid users = @nobody-has-access"));
        let old = section("old");
        assert!(!old.contains("write list"));
        assert!(old.contains("force user = root"));
    }
}
