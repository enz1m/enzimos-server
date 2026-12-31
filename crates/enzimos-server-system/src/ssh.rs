use crate::storage::{try_run, valid_name};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::fs::{self, File};
use std::io::Write;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::process::Command;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};

type Result<T> = std::result::Result<T, Box<dyn std::error::Error + Send + Sync>>;
const STATE: &str = "/var/lib/enzimos-server-system/ssh.json";
/// Keys of [`APART`] types. An earlier version turns SSH off when `ssh.json`
/// holds a type it does not know, and drops what else it does not know there.
const MORE: &str = "/var/lib/enzimos-server-system/ssh-more-keys.json";
const HOST: &str = "/var/lib/enzimos-server-system/ssh_host_ed25519_key";
const SOCKET: &str = "enzimos-ssh.socket";
const UNIT: &str = "/run/systemd/system/enzimos-ssh.socket";
const SERVICE: &str = "/run/systemd/system/enzimos-ssh@.service";
const RUN: &str = "/run/enzimos-ssh";
const CONFIG: &str = "/run/enzimos-ssh/config";
const APART: &str = "ssh-mldsa44-ed25519 ";
static LOCK: Mutex<()> = Mutex::new(());
/// An earlier version leaves [`MORE`] alone when an account is deleted, so
/// after a start its keys wait until the API has named the accounts.
static ACCOUNTS_KNOWN: AtomicBool = AtomicBool::new(false);

#[derive(Default, Deserialize)]
struct Settings {
    enabled: bool,
    interface: String,
    keys: Vec<Key>,
}
#[derive(Serialize, Deserialize)]
struct Key {
    uid: String,
    user: String,
    public: String,
    fingerprint: String,
}
impl Key {
    fn login(&self) -> String {
        format!(
            "ez-{}-{}",
            self.user.chars().take(13).collect::<String>(),
            &self.uid[..14]
        )
    }
    fn apart(&self) -> bool {
        self.public.starts_with(APART)
    }
}
fn account(user: &str, uid: &str) -> Result<()> {
    if !valid_name(user) || uid.len() != 32 || !uid.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err("Invalid account".into());
    }
    Ok(())
}
fn load() -> Result<Settings> {
    let mut config = match fs::read(STATE) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Settings::default(),
        other => serde_json::from_slice(&other?)?,
    };
    for key in &config.keys {
        account(&key.user, &key.uid)?;
    }
    config.keys.extend(more_keys());
    Ok(config)
}
/// Whatever is wrong with this file must not keep the other keys from working.
fn more_keys() -> Vec<Key> {
    match fs::read(MORE) {
        Ok(data) => readable(&data),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Vec::new(),
        Err(e) => {
            tracing::warn!("{MORE}: {e}");
            Vec::new()
        }
    }
}
fn readable(data: &[u8]) -> Vec<Key> {
    let stored: Vec<Value> = serde_json::from_slice(data).unwrap_or_else(|e| {
        tracing::warn!("{MORE}: {e}");
        Vec::new()
    });
    stored
        .into_iter()
        .filter_map(|v| serde_json::from_value::<Key>(v).ok())
        .filter(|k| {
            k.apart()
                && account(&k.user, &k.uid).is_ok()
                && public_key(&k.public).is_ok_and(|p| p == k.public)
        })
        .collect()
}
/// The contents of [`STATE`] and [`MORE`].
fn pack(config: &Settings) -> Result<(Vec<u8>, Vec<u8>)> {
    let (more, keys): (Vec<_>, Vec<_>) = config.keys.iter().partition(|k| k.apart());
    let stored = json!({"enabled":config.enabled,"interface":config.interface,"keys":keys});
    Ok((serde_json::to_vec(&stored)?, serde_json::to_vec(&more)?))
}
fn keep_accounts(config: &mut Settings, uids: &[String]) {
    config.keys.retain(|k| !k.apart() || uids.contains(&k.uid));
    config.enabled &= !config.keys.is_empty();
}
fn write(path: &str, bytes: &[u8], mode: u32) -> Result<()> {
    let parent = Path::new(path).parent().ok_or("Missing directory")?;
    let mut tmp = tempfile::NamedTempFile::new_in(parent)?;
    tmp.write_all(bytes)?;
    tmp.as_file()
        .set_permissions(fs::Permissions::from_mode(mode))?;
    tmp.as_file().sync_all()?;
    tmp.persist(path)?;
    File::open(parent)?.sync_all()?;
    Ok(())
}
fn public_key(raw: &str) -> Result<String> {
    let line = raw
        .strip_suffix("\r\n")
        .or_else(|| raw.strip_suffix('\n'))
        .unwrap_or(raw);
    if line.len() > 8192 || line.contains(['\n', '\r', '\0']) {
        return Err("Supply one public key".into());
    }
    let mut fields = line.split_ascii_whitespace();
    let kind = fields.next().unwrap_or_default();
    let blob = fields.next().unwrap_or_default();
    if !matches!(
        kind,
        "ssh-ed25519"
            | "ssh-rsa"
            | "ecdsa-sha2-nistp256"
            | "ecdsa-sha2-nistp384"
            | "ecdsa-sha2-nistp521"
            | "ssh-mldsa44-ed25519"
    ) || blob.is_empty()
        || !blob
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"+/=".contains(&b))
    {
        return Err("Supply a plain OpenSSH public key without options".into());
    }
    Ok(format!("{kind} {blob}\n"))
}
fn fingerprint(public: &str) -> Result<String> {
    let mut temp = tempfile::NamedTempFile::new_in("/run")?;
    temp.write_all(public.as_bytes())?;
    let info = try_run(
        "ssh-keygen",
        &[
            "-E",
            "sha256",
            "-l",
            "-f",
            temp.path().to_str().ok_or("Invalid path")?,
        ],
    )
    .ok_or("OpenSSH rejected the public key")?;
    let mut parts = info.split_ascii_whitespace();
    let bits = parts.next().unwrap_or_default().parse::<usize>()?;
    if public.starts_with("ssh-rsa ") && bits < 2048 {
        return Err("RSA keys require at least 2048 bits".into());
    }
    Ok(parts
        .next()
        .filter(|v| v.starts_with("SHA256:"))
        .ok_or("Missing fingerprint")?
        .to_owned())
}
fn host() -> Result<String> {
    if !Path::new(HOST).try_exists()? {
        command(
            "ssh-keygen",
            &["-q", "-t", "ed25519", "-N", "", "-C", "server", "-f", HOST],
        )?;
    }
    let public = try_run("ssh-keygen", &["-y", "-f", HOST]).ok_or("Cannot load SSH host key")?;
    fingerprint(&public_key(&public)?)
}
fn command(bin: &str, args: &[&str]) -> Result<()> {
    if Command::new(bin).args(args).output()?.status.success() {
        Ok(())
    } else {
        Err(format!("{bin} failed. Check the SSH service and selected interface.").into())
    }
}
fn interfaces() -> Vec<String> {
    crate::network::interfaces()
        .into_iter()
        .filter(|i| {
            matches!(
                i.kind.as_str(),
                "ethernet" | "bond" | "bridge" | "vlan" | "wifi" | "wireguard"
            ) && valid_interface(&i.name)
        })
        .map(|i| i.name)
        .collect()
}
fn valid_interface(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 15
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
        && !matches!(name, "." | ".." | "lo")
}
fn socket(interface: &str) -> Result<String> {
    let binding = if interface.is_empty() {
        String::new()
    } else if valid_interface(interface) {
        format!("BindToDevice={interface}\n")
    } else {
        return Err("Invalid network interface".into());
    };
    Ok(format!(
        "[Socket]\nListenStream=22\n{binding}Accept=yes\nMaxConnections=32\nMaxConnectionsPerSource=6\n"
    ))
}
// The "-" keeps a rejected login, which ends sshd with an error, from leaving
// a failed unit behind.
const SESSION: &str = "[Unit]
PartOf=enzimos-ssh.socket
[Service]
ExecStart=-/usr/bin/sshd -i -e -f /run/enzimos-ssh/config
StandardInput=socket
StandardOutput=socket
StandardError=journal
NoNewPrivileges=yes
PrivateTmp=yes
";
fn daemon(users: &[String]) -> Result<String> {
    if users.is_empty() {
        return Err("Add a public key before enabling SSH".into());
    }
    Ok(format!(
        "HostKey {HOST}
AuthorizedKeysFile {RUN}/%u
AllowUsers {}
UsePAM yes
AuthenticationMethods publickey
PubkeyAuthentication yes
PasswordAuthentication no
PermitEmptyPasswords no
KbdInteractiveAuthentication no
PermitRootLogin no
HostbasedAuthentication no
StrictModes yes
DisableForwarding yes
PermitTunnel no
PermitUserEnvironment no
PermitUserRC no
LoginGraceTime 30
MaxAuthTries 3
Subsystem sftp internal-sftp
",
        users.join(" ")
    ))
}
fn ensure_login(login: &str, uid: &str) -> Result<()> {
    let marker = format!("enzimos-ssh-{uid}");
    if try_run("getent", &["passwd", login]).is_none() {
        command(
            "useradd",
            &[
                "--create-home",
                "--user-group",
                "--shell",
                "/bin/bash",
                "--comment",
                &marker,
                "--key",
                "UID_MIN=30000",
                "--key",
                "UID_MAX=39999",
                login,
            ],
        )?;
    }
    let row = try_run("getent", &["passwd", login]).ok_or("SSH login unavailable")?;
    let fields: Vec<_> = row.trim().split(':').collect();
    if fields.len() != 7
        || fields[0] != login
        || fields[4] != marker
        || !(30000..40000).contains(&fields[2].parse::<u32>()?)
    {
        return Err("SSH login identity conflict".into());
    }
    Ok(())
}
fn active() -> bool {
    try_run("systemctl", &["is-active", "--quiet", SOCKET]).is_some()
}
fn stop() -> Result<()> {
    if Path::new(UNIT).try_exists()? {
        command("systemctl", &["stop", SOCKET])?;
        if active() {
            return Err("Cannot stop SSH".into());
        }
    }
    if Path::new(RUN).try_exists()? {
        for entry in fs::read_dir(RUN)? {
            let entry = entry?;
            if entry.file_name() == "config"
                || entry.file_name().to_string_lossy().starts_with("ez-")
            {
                fs::remove_file(entry.path())?;
            }
        }
    }
    Ok(())
}
fn apply(config: &Settings) -> Result<()> {
    if !config.enabled {
        return Ok(());
    }
    let socket = socket(&config.interface)?;
    if !config.interface.is_empty() && !Path::new("/sys/class/net").join(&config.interface).exists()
    {
        return Err("Selected interface unavailable. SSH is off.".into());
    }
    let mut files: BTreeMap<String, String> = BTreeMap::new();
    let known = ACCOUNTS_KNOWN.load(Ordering::SeqCst);
    for key in config.keys.iter().filter(|k| known || !k.apart()) {
        let usable = || -> Result<(String, String)> {
            let public = public_key(&key.public)?;
            if fingerprint(&public)? != key.fingerprint {
                return Err("Invalid stored public key".into());
            }
            let login = key.login();
            ensure_login(&login, &key.uid)?;
            Ok((login, public))
        };
        match usable() {
            Ok((login, public)) => files.entry(login).or_default().push_str(&public),
            Err(e) if key.apart() => tracing::warn!("SSH key of {} left out: {e}", key.user),
            Err(e) => return Err(e),
        }
    }
    if files.is_empty() && !known && !config.keys.is_empty() {
        return Ok(());
    }
    let cfg = daemon(&files.keys().cloned().collect::<Vec<_>>())?;
    host()?;
    fs::create_dir_all(RUN)?;
    fs::set_permissions(RUN, fs::Permissions::from_mode(0o755))?;
    for (login, keys) in files {
        write(&format!("{RUN}/{login}"), keys.as_bytes(), 0o644)?;
    }
    write(CONFIG, cfg.as_bytes(), 0o600)?;
    command("/usr/bin/sshd", &["-t", "-f", CONFIG])?;
    write(SERVICE, SESSION.as_bytes(), 0o644)?;
    write(UNIT, socket.as_bytes(), 0o644)?;
    command("systemctl", &["daemon-reload"])?;
    command("systemctl", &["start", SOCKET])
}
fn save(config: &Settings) -> Result<()> {
    let (state, more) = pack(config)?;
    if more != serde_json::to_vec(&more_keys())? {
        write(MORE, &more, 0o600)?;
    }
    write(STATE, &state, 0o600)
}
fn commit(config: &Settings) -> Result<()> {
    stop()?;
    save(config)?;
    apply(config)
}
/// Drops keys of accounts deleted while an earlier version ran and lets the
/// others in. Sessions stay open: nothing in use is taken away.
fn accounts_known(uids: &[String]) -> Result<()> {
    if ACCOUNTS_KNOWN.load(Ordering::SeqCst) {
        return Ok(());
    }
    let mut config = load()?;
    let before = config.keys.len();
    keep_accounts(&mut config, uids);
    if config.keys.len() != before {
        save(&config)?;
    }
    ACCOUNTS_KNOWN.store(true, Ordering::SeqCst);
    if config.keys.iter().any(Key::apart) {
        apply(&config)?;
    }
    Ok(())
}
pub fn reconcile() -> Result<()> {
    let _guard = LOCK.lock().map_err(|_| "SSH settings locked")?;
    stop()?;
    apply(&load()?)
}
pub fn forget(uid: &str) -> Result<()> {
    let _guard = LOCK.lock().map_err(|_| "SSH settings locked")?;
    let mut config = load()?;
    if config.keys.iter().any(|k| k.uid == uid) {
        config.keys.retain(|k| k.uid != uid);
        config.enabled &= !config.keys.is_empty();
        commit(&config)?;
    }
    Ok(())
}
pub fn request(raw: &str) -> Result<Value> {
    let _guard = LOCK.lock().map_err(|_| "SSH settings locked")?;
    let v: Value = serde_json::from_str(raw)?;
    if v["action"] == "accounts" {
        accounts_known(&serde_json::from_value::<Vec<String>>(v["uids"].clone())?)?;
        return Ok(json!({}));
    }
    let text = |name: &str| v[name].as_str().unwrap_or_default();
    let mut config = load()?;
    let interfaces = interfaces();
    let action = text("action");
    match action {
        "list" => (),
        "add" => {
            let (user, uid) = (text("user"), text("uid"));
            account(user, uid)?;
            let public = public_key(text("key"))?;
            let fingerprint = fingerprint(&public)?;
            if config.keys.len() >= 64 || config.keys.iter().any(|k| k.fingerprint == fingerprint) {
                return Err("Duplicate key or key limit reached".into());
            }
            config.keys.push(Key {
                uid: uid.into(),
                user: user.into(),
                public,
                fingerprint,
            });
        }
        "remove" => {
            let index = config
                .keys
                .iter()
                .position(|k| k.fingerprint == text("fingerprint"))
                .ok_or("Unknown key")?;
            config.keys.remove(index);
            config.enabled &= !config.keys.is_empty();
        }
        "configure" => {
            config.enabled = v["enabled"].as_bool().ok_or("Select an SSH state")?;
            if config.enabled {
                config.interface = v["interface"].as_str().ok_or("Select an interface")?.into();
                if config.keys.is_empty() {
                    return Err("Add a public key before enabling SSH".into());
                }
                if !config.interface.is_empty() && !interfaces.contains(&config.interface) {
                    return Err("Choose an available LAN or VPN interface".into());
                }
            }
        }
        _ => return Err("Unknown SSH action".into()),
    }
    if action != "list" {
        commit(&config)?;
    }
    let keys = config
        .keys
        .iter()
        .map(|k| json!({"user":k.user,"login":k.login(),"fingerprint":k.fingerprint}))
        .collect::<Vec<_>>();
    Ok(
        json!({"keys":keys,"interface":config.interface,"interfaces":interfaces,"enabled":config.enabled,"active":active(),"host":host()?}),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn only_a_single_plain_key_is_accepted() {
        assert_eq!(
            public_key("ssh-ed25519 AAAA label\r\n").unwrap(),
            "ssh-ed25519 AAAA\n"
        );
        for bad in [
            "command=whoami ssh-ed25519 AAAA",
            "ssh-ed25519 AAAA\nssh-ed25519 BBBB",
            "-----BEGIN OPENSSH PRIVATE KEY-----",
            "ssh-ed25519-cert-v01@openssh.com AAAA",
            "ssh-rsa a!",
        ] {
            assert!(public_key(bad).is_err());
        }
        assert!(account("root\nPermitRootLogin yes", &"0".repeat(32)).is_err());
    }
    #[test]
    fn an_earlier_version_saving_its_keys_leaves_the_others() {
        let key = |uid: &str, public: &str| Key {
            uid: uid.repeat(32),
            user: "anna".into(),
            public: public_key(public).unwrap(),
            fingerprint: public.into(),
        };
        let kinds = [
            "ssh-ed25519 AAAA",
            "ssh-rsa AAAA",
            "ecdsa-sha2-nistp256 AAAA",
            "ecdsa-sha2-nistp384 AAAA",
            "ecdsa-sha2-nistp521 AAAA",
            "ssh-mldsa44-ed25519 AAAA",
        ];
        let mut keys: Vec<_> = kinds.iter().map(|k| key("0", k)).collect();
        keys.push(key("1", "ssh-mldsa44-ed25519 BBBB"));
        let (state, more) = pack(&Settings {
            enabled: true,
            keys,
            ..Settings::default()
        })
        .unwrap();
        // What an earlier version reads, and writes back without the rest.
        let mut config: Settings = serde_json::from_slice(&state).unwrap();
        assert_eq!(config.keys.len(), 5);
        assert!(!config.keys.iter().any(Key::apart));
        config.keys.extend(readable(&more));
        assert_eq!(config.keys.len(), 7);
        // Account 1 was deleted meanwhile.
        keep_accounts(&mut config, &["0".repeat(32)]);
        assert_eq!(config.keys.len(), 6);
        assert_eq!(config.keys[5].public, "ssh-mldsa44-ed25519 AAAA\n");
        assert!(config.enabled && readable(b"[{").is_empty());
    }
    #[test]
    fn socket_and_daemon_fail_closed() {
        assert!(!Settings::default().enabled);
        assert!(daemon(&[]).is_err());
        assert!(socket("lan\nListenStream=23").is_err());
        assert!(
            socket("enzimos-vpn")
                .unwrap()
                .contains("BindToDevice=enzimos-vpn\n")
        );
        let config = daemon(&["ez-account".into()]).unwrap();
        for line in [
            "PermitRootLogin no",
            "KbdInteractiveAuthentication no",
            "DisableForwarding yes",
            "AuthenticationMethods publickey",
            "PasswordAuthentication no",
            "AllowUsers ez-account",
        ] {
            assert!(config.lines().any(|v| v == line));
        }
    }
}
