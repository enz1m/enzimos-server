//! The locked rooms Codex, Claude and Antigravity run in: one unit, user and
//! folder per administrator and program. `enzimos-server-agent-start` checks
//! the finished room at every start.
use crate::storage::try_run;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::fs;
use std::io::Write;
use std::os::unix::fs::{PermissionsExt, chown, symlink};
use std::path::Path;
use std::sync::Mutex;

type Result<T> = std::result::Result<T, Box<dyn std::error::Error + Send + Sync>>;
const STATE: &str = "/var/lib/enzimos-server-system/agent-rooms.json";
const FOLDERS: &str = "/var/lib/enzimos-server-agents";
const PROGRAMS: &str = "/var/lib/enzimos-server-programs";
const UNITS: &str = "/run/systemd/system";
const NAMES: [&str; 3] = ["codex", "claude", "antigravity"];
/// The person's harness, which talks to the programs and owns their sockets.
const HARNESS: &str = "harness";
pub(crate) const COMMENT: &str = "enzimOS Server agent";
const NUMBERS: std::ops::RangeInclusive<u32> = 40000..=49999;
const SERVICE: &str = include_str!("room.service");
static LOCK: Mutex<()> = Mutex::new(());

#[derive(Default, Serialize, Deserialize)]
struct Rooms {
    /// The highest number ever given out. None is used twice: a folder left
    /// behind would give its login to someone else.
    last: u32,
    users: Vec<User>,
}

#[derive(Serialize, Deserialize)]
struct User {
    account: String,
    role: String,
    number: u32,
    /// Whether the room may be used. The harness's own row is always open.
    open: bool,
    /// The account is gone, and its folders still have to be deleted.
    #[serde(default)]
    leaving: bool,
}

impl User {
    fn name(&self) -> String {
        format!("enzimos-agent-{}", self.number)
    }
    fn unit(&self) -> String {
        format!("enzimos-server-agent-{}-{}", self.role, self.account)
    }
    fn is_program(&self) -> bool {
        self.role != HARNESS
    }
}

impl Rooms {
    fn load() -> Result<Self> {
        match fs::read(STATE) {
            Ok(data) => Ok(serde_json::from_slice(&data)?),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Self::default()),
            Err(e) => Err(e.into()),
        }
    }

    fn save(&self) -> Result<()> {
        write(STATE, &serde_json::to_vec(self)?, 0o600)
    }

    fn number(&self, account: &str, role: &str) -> Option<u32> {
        let user = self
            .users
            .iter()
            .find(|u| u.account == account && u.role == role)?;
        Some(user.number)
    }

    /// Opens exactly these programs for the account.
    fn choose(&mut self, account: &str, programs: &[&str]) -> Result<()> {
        if self.users.iter().any(|u| u.account == account && u.leaving) {
            return Err("This account is being removed".into());
        }
        for role in programs.iter().copied().chain([HARNESS]) {
            if self.number(account, role).is_none() {
                let number = NUMBERS.start().max(&(self.last + 1)).to_owned();
                if !NUMBERS.contains(&number) {
                    return Err("No more users for agent programs".into());
                }
                self.last = number;
                self.users.push(User {
                    account: account.into(),
                    role: role.into(),
                    number,
                    open: true,
                    leaving: false,
                });
            }
        }
        for user in self.users.iter_mut().filter(|u| u.account == account) {
            user.open = !user.is_program() || programs.contains(&user.role.as_str());
        }
        Ok(())
    }
}

fn account(id: &str) -> Result<&str> {
    let right = id.len() == 32 && id.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'));
    right.then_some(id).ok_or_else(|| "Invalid account".into())
}

fn write(path: &str, bytes: &[u8], mode: u32) -> Result<()> {
    let parent = Path::new(path).parent().ok_or("Missing directory")?;
    let mut tmp = tempfile::NamedTempFile::new_in(parent)?;
    tmp.write_all(bytes)?;
    tmp.as_file()
        .set_permissions(fs::Permissions::from_mode(mode))?;
    tmp.as_file().sync_all()?;
    tmp.persist(path)?;
    fs::File::open(parent)?.sync_all()?;
    Ok(())
}

fn command(bin: &str, args: &[&str]) -> Result<()> {
    match try_run(bin, args) {
        Some(_) => Ok(()),
        None => Err(format!("{bin} {} failed", args.first().unwrap_or(&"")).into()),
    }
}

/// Only below folders of root: anyone else could put a link in its place.
fn folder(path: &str, mode: u32, owner: u32, group: u32) -> Result<()> {
    fs::create_dir_all(path)?;
    chown(path, Some(owner), Some(group))?;
    fs::set_permissions(path, fs::Permissions::from_mode(mode))?;
    Ok(())
}

fn add_user(user: &User) -> Result<()> {
    let (name, number) = (user.name(), user.number.to_string());
    match nix::unistd::User::from_name(&name)? {
        Some(found) if found.uid.as_raw() == user.number && found.gid.as_raw() == user.number => {
            return Ok(());
        }
        Some(_) => return Err(format!("{name} belongs to something else").into()),
        None => {}
    }
    if nix::unistd::User::from_uid(user.number.into())?.is_some() {
        return Err(format!("The number {number} is taken").into());
    }
    if nix::unistd::Group::from_name(&name)?.is_none() {
        command("groupadd", &["--gid", &number, &name])?;
    }
    command(
        "useradd",
        &[
            "--no-create-home",
            "--home-dir",
            "/nonexistent",
            "--shell",
            "/usr/bin/nologin",
            "--comment",
            COMMENT,
            "--uid",
            &number,
            "--gid",
            &number,
            &name,
        ],
    )
}

fn socket(user: &User, harness: &str) -> String {
    let role = &user.role;
    // The room's folders are bound from what these two provide.
    format!(
        "[Unit]
Requires=var-lib-enzimos\\x2dserver\\x2dagents.mount enzimos-server-agent-egress@{role}.socket
After=var-lib-enzimos\\x2dserver\\x2dagents.mount enzimos-server-agent-egress@{role}.socket

[Socket]
ListenStream=/run/enzimos-server-rooms/{}/{role}/start.sock
SocketUser={harness}
SocketMode=0600
Accept=yes
MaxConnections=1
",
        user.account
    )
}

fn service(user: &User) -> String {
    SERVICE
        .replace("%PROGRAM%", &user.role)
        .replace("%ACCOUNT%", &user.account)
        .replace("%NUMBER%", &user.number.to_string())
}

/// Makes the units and folders of one program. `/run` is empty after a
/// restart, so this also happens at every start of the server.
fn make(user: &User, harness: &User) -> Result<()> {
    let (role, account) = (&user.role, &user.account);
    let room = format!("/run/enzimos-server-rooms/{account}/{role}");
    folder("/run/enzimos-server-rooms", 0o755, 0, 0)?;
    folder(&format!("/run/enzimos-server-rooms/{account}"), 0o755, 0, 0)?;
    folder(&room, 0o755, 0, 0)?;
    folder(&format!("{room}/root"), 0o755, 0, 0)?;
    folder(&format!("{room}/root/usr"), 0o755, 0, 0)?;
    folder(&format!("{room}/root/usr/lib"), 0o755, 0, 0)?;
    // systemd adds this link at the second start, and the check wants every
    // start to find the same.
    match symlink("usr/lib", format!("{room}/root/lib")) {
        Err(e) if e.kind() != std::io::ErrorKind::AlreadyExists => return Err(e.into()),
        _ => {}
    }
    // Only the harness gets as far as its tool sockets, which anyone may open.
    // Its user can't change the folders above them: the room shows what is there.
    let chat = format!("/run/enzimos-server-chat/{account}");
    let group = harness.number;
    folder("/run/enzimos-server-chat", 0o755, 0, 0)?;
    folder(&chat, 0o750, 0, group)?;
    folder(&format!("{chat}/bridge"), 0o750, 0, group)?;
    folder(&format!("{chat}/bridge/{role}"), 0o711, group, group)?;
    folder(PROGRAMS, 0o755, 0, 0)?;
    folder(&format!("{PROGRAMS}/{role}"), 0o755, 0, 0)?;
    folder(FOLDERS, 0o711, 0, 0)?;
    let unit = user.unit();
    write(
        &format!("{UNITS}/{unit}@.service"),
        service(user).as_bytes(),
        0o644,
    )?;
    write(
        &format!("{UNITS}/{unit}.socket"),
        socket(user, &harness.name()).as_bytes(),
        0o644,
    )
}

fn stop(user: &User) -> Result<()> {
    let unit = user.unit();
    if Path::new(&format!("{UNITS}/{unit}.socket")).try_exists()? {
        // One after the other, or a chat that starts meanwhile would stay.
        command("systemctl", &["stop", &format!("{unit}.socket")])?;
        command("systemctl", &["stop", &format!("{unit}@*.service")])?;
        // The socket last: it says that there is something left to stop.
        gone(fs::remove_file(format!("{UNITS}/{unit}@.service")))?;
        fs::remove_file(format!("{UNITS}/{unit}.socket"))?;
    }
    Ok(())
}

fn gone(removed: std::io::Result<()>) -> Result<()> {
    match removed {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e.into()),
        _ => Ok(()),
    }
}

/// Deletes a folder a program could write to, whatever it left there.
/// `rm` copes with folders nested deeper than one process may open.
pub(crate) fn remove(path: &Path) -> Result<()> {
    let mounts = fs::read_to_string("/proc/self/mountinfo")?;
    if mounts
        .lines()
        .filter_map(|line| line.split(' ').nth(4))
        .any(|mount| Path::new(mount).starts_with(path))
    {
        return Err("Something is mounted there".into());
    }
    let path = path.to_str().ok_or("Invalid folder")?;
    let all = ["-rf", "--", path];
    if command("rm", &all).is_ok() {
        return Ok(());
    }
    // Its owner can make a Btrfs subvolume and set it to read-only, which
    // stops root too. The top of a subvolume always has the number 256.
    let _ = command(
        "find",
        &[
            path, "-type", "d", "-inum", "256", "-execdir", "btrfs", "property", "set", "-f",
            "-ts", "{}", "ro", "false", ";",
        ],
    );
    command("rm", &all)
}

/// Folder first, then the user: a number without a folder can't leak a login.
fn delete(user: &User) -> Result<()> {
    let id = account(&user.account)?;
    if user.is_program() {
        remove(format!("{FOLDERS}/{id}/{}", user.role).as_ref())?;
        remove(format!("/run/enzimos-server-rooms/{id}/{}", user.role).as_ref())?;
    } else {
        remove(format!("/run/enzimos-server-chat/{id}").as_ref())?;
    }
    // Refused until the last program's folder is gone.
    let _ = fs::remove_dir(format!("{FOLDERS}/{id}"));
    let _ = fs::remove_dir(format!("/run/enzimos-server-rooms/{id}"));
    if nix::unistd::User::from_name(&user.name())?.is_some() {
        command("userdel", &[&user.name()])?;
    }
    Ok(())
}

fn prepare(rooms: &Rooms, user: &User) -> Result<()> {
    let harness = rooms
        .users
        .iter()
        .find(|h| h.account == user.account && !h.is_program())
        .ok_or("Missing harness user")?;
    add_user(harness)?;
    add_user(user)?;
    make(user, harness)
}

/// Brings every room to what the table says. A broken one never keeps the
/// others from it: only what fails for `account` is an error.
fn apply(rooms: &mut Rooms, account: Option<&str>) -> Result<()> {
    let mut failed = None;
    let mut worked = |user: &User, result: Result<()>| match result {
        Ok(()) => true,
        Err(e) => {
            tracing::warn!(unit = user.unit(), %e, "agent room failed");
            if account == Some(user.account.as_str()) {
                failed.get_or_insert(e);
            }
            false
        }
    };
    let mut running = Vec::new();
    for user in rooms
        .users
        .iter()
        .filter(|u| u.is_program() && (!u.open || u.leaving))
    {
        if !worked(user, stop(user)) {
            running.push(user.account.clone());
        }
    }
    // What can't be deleted now stays in the table and is tried again. The
    // account itself is free to go: nothing of it runs any more.
    rooms.users.retain(|user| {
        !user.leaving
            || running.contains(&user.account)
            || delete(user)
                .inspect_err(|e| tracing::warn!(unit = user.unit(), %e, "agent room stays"))
                .is_err()
    });
    if let Err(e) = rooms.save() {
        tracing::warn!(%e, "removed agent rooms stay in the table");
    }
    let mut ready = Vec::new();
    for user in rooms
        .users
        .iter()
        .filter(|u| u.is_program() && u.open && !u.leaving)
    {
        if worked(user, prepare(rooms, user)) {
            ready.push(user);
        }
    }
    if let Err(e) = command("systemctl", &["daemon-reload"]) {
        tracing::warn!(%e, "agent rooms");
    }
    for user in ready {
        let socket = format!("{}.socket", user.unit());
        worked(user, command("systemctl", &["start", &socket]));
    }
    failed.map_or(Ok(()), Err)
}

pub fn reconcile() -> Result<()> {
    let _guard = LOCK.lock().map_err(|_| "Agent rooms locked")?;
    let mut rooms = Rooms::load()?;
    if rooms.users.is_empty() {
        return Ok(());
    }
    apply(&mut rooms, None)
}

/// Removes everything of an account that no longer exists. Fails only while
/// one of its programs can't be stopped.
pub fn forget(id: &str) -> Result<()> {
    let _guard = LOCK.lock().map_err(|_| "Agent rooms locked")?;
    let mut rooms = Rooms::load()?;
    let mut found = false;
    for user in rooms.users.iter_mut().filter(|u| u.account == id) {
        user.leaving = true;
        found = true;
    }
    if !found {
        return Ok(());
    }
    rooms.save()?;
    apply(&mut rooms, Some(id))
}

/// `{"account": ID, "programs": ["codex", …]}`: the programs this
/// administrator may use from now on. None closes all; the logins stay.
pub fn request(raw: &str) -> Result<Value> {
    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    struct Request {
        account: String,
        programs: Vec<String>,
    }
    let _guard = LOCK.lock().map_err(|_| "Agent rooms locked")?;
    let request: Request = serde_json::from_str(raw)?;
    let id = account(&request.account)?;
    let programs: Vec<&str> = NAMES
        .into_iter()
        .filter(|n| request.programs.iter().any(|p| p == n))
        .collect();
    if programs.len() != request.programs.len() {
        return Err("Unknown program".into());
    }
    let mut rooms = Rooms::load()?;
    if programs.is_empty() && rooms.number(id, HARNESS).is_none() {
        return Ok(json!({}));
    }
    rooms.choose(id, &programs)?;
    // Before the users exist, so a number counts as used even if this stops here.
    rooms.save()?;
    apply(&mut rooms, Some(id))?;
    Ok(json!({}))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_number_is_never_given_out_twice() {
        let (anna, ben) = ("a".repeat(32), "b".repeat(32));
        let mut rooms = Rooms::default();
        rooms.choose(&anna, &["codex", "claude"]).unwrap();
        let first = rooms.last;
        assert_eq!((rooms.users.len(), first), (3, 40002));
        rooms.choose(&anna, &["codex"]).unwrap();
        assert_eq!(rooms.last, first);
        let open: Vec<_> = rooms
            .users
            .iter()
            .filter(|u| u.open)
            .map(|u| u.role.as_str())
            .collect();
        assert_eq!(open, ["codex", "harness"]);
        rooms.users.clear();
        rooms.choose(&ben, &["codex"]).unwrap();
        assert!(rooms.users.iter().all(|u| u.number > first));
        rooms.users[0].leaving = true;
        assert!(rooms.choose(&ben, &["codex"]).is_err());
    }

    #[test]
    fn requests_name_only_an_account_and_known_programs() {
        for bad in [
            r#"{"account":"../../x","programs":["codex"]}"#,
            r#"{"account":"00000000000000000000000000000000","programs":["sh"]}"#,
            r#"{"account":"00000000000000000000000000000000","programs":[],"user":"root"}"#,
        ] {
            assert!(request(bad).is_err(), "{bad}");
        }
    }
}
