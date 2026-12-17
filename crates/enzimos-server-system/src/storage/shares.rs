//! SMB shares and the accounts that use them.
//!
//! Every server account is also a share login: a system user in the
//! `enzimos-shares` group with no shell and no home, and a Samba password set
//! whenever the account's password is set. Access per share is enforced by
//! Samba (`valid users`, `read list`, `write list`); on disk, share folders
//! belong to the group so that Samba's checks are the ones that matter.
//! Samba is configured for SMB3 only, with signing required and no guests.

use std::io::Write;
use std::process::{Command, Stdio};

use enzimos_server_protocol::{Share, ShareAccess, ShareLevel};
use serde_json::{Value, json};

use super::state::{ShareConfig, StateFiles};
use super::{POOL_ROOT, param_str, run, try_run, valid_name};
use crate::operation::Refusal;
use crate::provider::{ProgressFn, Provider, RunFuture};

/// The group of share logins, created by the package's sysusers file.
pub const GROUP: &str = "enzimos-shares";
/// Marks system users this server created.
const COMMENT: &str = "enzimOS Server account";
const SMB_CONF: &str = "/etc/samba/smb.conf";

/// Account names, as the API accepts them.
pub fn valid_user(name: &str) -> bool {
    valid_name(name)
}

/// The whole `smb.conf` for these shares.
pub fn render(shares: &[ShareConfig]) -> String {
    let mut out = String::from(
        "# Written by enzimOS Server; changes here are replaced.\n\
         [global]\n\
         \tserver string = enzimOS Server\n\
         \tserver role = standalone server\n\
         \tsecurity = user\n\
         \tpassdb backend = tdbsam\n\
         \tmap to guest = never\n\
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
         \tlog level = 1\n",
    );
    for share in shares {
        let users = |level: Option<ShareLevel>| {
            share
                .access
                .iter()
                .filter(|a| level.is_none_or(|l| a.level == l))
                .map(|a| a.user.as_str())
                .collect::<Vec<_>>()
                .join(" ")
        };
        out.push_str(&format!("\n[{}]\n\tpath = {}\n", share.name, share.path));
        // An empty list would mean "everyone" to Samba; nobody is meant.
        let valid = users(None);
        out.push_str(&format!(
            "\tvalid users = {}\n",
            if valid.is_empty() {
                "@nobody-has-access"
            } else {
                &valid
            }
        ));
        out.push_str("\tread only = yes\n\tbrowseable = yes\n\tguest ok = no\n");
        if share.read_only {
            // Imported storage is mounted read-only; files keep the other
            // system's owners, so reads go through root.
            out.push_str("\tforce user = root\n");
        } else {
            let writers = users(Some(ShareLevel::Write));
            if !writers.is_empty() {
                out.push_str(&format!("\twrite list = {writers}\n"));
            }
            out.push_str(&format!(
                "\tforce group = {GROUP}\n\tcreate mask = 0660\n\tdirectory mask = 2770\n"
            ));
        }
    }
    out
}

/// Writes `smb.conf` from the durable and imported shares and makes Samba
/// use it: running while there are shares, stopped otherwise.
pub fn apply(state: &StateFiles) -> Result<(), Refusal> {
    let mut shares = state.durable().shares;
    shares.extend(state.runtime().imports.into_iter().flat_map(|i| i.shares));
    let config = render(&shares);
    let temporary = format!("{SMB_CONF}.new");
    std::fs::create_dir_all("/etc/samba")
        .map_err(|e| Refusal("share-config-failed", e.to_string()))?;
    std::fs::write(&temporary, &config)
        .map_err(|e| Refusal("share-config-failed", e.to_string()))?;
    run(
        "share-config-failed",
        "testparm",
        &["-s", "--suppress-prompt", &temporary],
    )?;
    std::fs::rename(&temporary, SMB_CONF)
        .map_err(|e| Refusal("share-config-failed", e.to_string()))?;
    // The server zone opens SMB only while something is shared. With
    // firewalld stopped, only its saved configuration changes.
    let service = if shares.is_empty() {
        "--remove-service=samba"
    } else {
        "--add-service=samba"
    };
    if try_run("systemctl", &["is-active", "--quiet", "firewalld.service"]).is_some() {
        let _ = try_run("firewall-cmd", &["--zone=enzimos-server", service]);
        let _ = try_run(
            "firewall-cmd",
            &["--permanent", "--zone=enzimos-server", service],
        );
    } else {
        let _ = try_run("firewall-offline-cmd", &["--zone=enzimos-server", service]);
    }
    if shares.is_empty() {
        let _ = try_run("systemctl", &["disable", "--now", "smb.service"]);
    } else {
        run(
            "share-config-failed",
            "systemctl",
            &["enable", "--now", "smb.service"],
        )?;
        let _ = try_run("smbcontrol", &["smbd", "reload-config"]);
    }
    super::nfs::apply(&shares)
}

/// Whether `name` is a share login this server created.
fn is_ours(name: &str) -> Option<bool> {
    let entry = try_run("getent", &["passwd", name])?;
    Some(entry.split(':').nth(4) == Some(COMMENT))
}

/// Creates the share login if needed and sets its Samba password. An empty
/// password removes the Samba password, so the login has no SMB access.
pub fn set_user(name: &str, password: &str) -> Result<(), Refusal> {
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
            run(
                "user-failed",
                "useradd",
                &[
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
                    "UID_MIN=20000",
                    "--key",
                    "UID_MAX=29999",
                    name,
                ],
            )?;
        }
    }
    if password.is_empty() {
        // `pdbedit -L -u` fails when there is no Samba entry: nothing to do.
        if try_run("pdbedit", &["-L", "-u", name]).is_some() {
            run("user-failed", "smbpasswd", &["-x", name])?;
        }
        return Ok(());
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
    Ok(())
}

/// Removes a share login and its access to every share.
pub fn remove_user(state: &StateFiles, name: &str) -> Result<(), Refusal> {
    if !valid_user(name) || is_ours(name) == Some(false) {
        return Err(Refusal("request-invalid", "not a share login".into()));
    }
    state.update_durable(|s| {
        for share in &mut s.shares {
            share.access.retain(|a| a.user != name);
        }
        Ok(())
    })?;
    state.update_runtime(|r| {
        for share in r.imports.iter_mut().flat_map(|i| i.shares.iter_mut()) {
            share.access.retain(|a| a.user != name);
        }
        Ok(())
    })?;
    apply(state)?;
    if is_ours(name) == Some(true) {
        let _ = try_run("smbpasswd", &["-x", name]);
        run("user-failed", "userdel", &[name])?;
    }
    Ok(())
}

fn parse_access(params: &Value) -> Result<Vec<ShareAccess>, Refusal> {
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

/// `share-set`: `{name, dataset, access}` creates or changes a share of a
/// dataset; `{name, access}` changes who may read an imported share.
pub struct ShareSet {
    pub state: StateFiles,
}

impl Provider for ShareSet {
    fn name(&self) -> &'static str {
        "share-set"
    }

    fn plan(&self, params: &Value) -> Result<Value, Refusal> {
        let name = param_str(params, "name")?;
        if !valid_name(name) {
            return Err(Refusal(
                "request-invalid",
                "share names are lowercase letters, digits, - and _".into(),
            ));
        }
        let access = parse_access(params)?;
        let nfs = parse_nfs(params)?;
        let durable = self.state.durable();
        let runtime = self.state.runtime();
        if let Some(imported) = runtime
            .imports
            .iter()
            .flat_map(|i| &i.shares)
            .find(|s| s.name == name)
        {
            if access.iter().any(|a| a.level == ShareLevel::Write) {
                return Err(Refusal("read-only", "imported storage is read-only".into()));
            }
            if nfs.is_some() {
                return Err(Refusal(
                    "request-invalid",
                    "imported storage is shared over SMB only".into(),
                ));
            }
            return Ok(
                json!({ "name": name, "path": imported.path, "source": imported.source, "readOnly": true, "access": access }),
            );
        }
        let dataset = param_str(params, "dataset")?;
        let (pool, _) = dataset
            .split_once('/')
            .ok_or_else(|| Refusal("request-invalid", "dataset is pool/name".into()))?;
        let managed = durable
            .pools
            .iter()
            .find(|p| p.name == pool)
            .ok_or_else(|| Refusal("pool-not-found", pool.to_owned()))?;
        // An adopted array's datasets are its top-level folders.
        let known = managed.datasets.iter().any(|d| d == dataset)
            || (managed.kind == enzimos_server_protocol::PoolKind::Array
                && super::array::folders(pool).iter().any(|d| d == dataset))
            || try_run("zfs", &["list", "-H", "-o", "name", dataset])
                .is_some_and(|o| o.trim() == dataset);
        if !known {
            return Err(Refusal("dataset-not-found", dataset.to_owned()));
        }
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
        Ok(json!({
            "name": name,
            "path": format!("{POOL_ROOT}/{dataset}"),
            "source": dataset,
            "readOnly": false,
            "access": access,
            "nfs": nfs,
            "replaces": durable.shares.iter().find(|s| s.name == name).map(|s| &s.source),
        }))
    }

    fn run(&self, plan: Value, progress: ProgressFn) -> RunFuture {
        let state = self.state.clone();
        Box::pin(async move {
            tokio::task::spawn_blocking(move || {
                let name = param_str(&plan, "name")?.to_owned();
                let access = parse_access(&plan)?;
                let nfs = parse_nfs(&plan)?;
                for entry in &access {
                    if is_ours(&entry.user) != Some(true) {
                        return Err(Refusal(
                            "user-not-found",
                            format!("{} has no share login yet", entry.user),
                        ));
                    }
                }
                progress("configuring");
                if plan["readOnly"] == true {
                    state.update_runtime(|r| {
                        let share = r
                            .imports
                            .iter_mut()
                            .flat_map(|i| i.shares.iter_mut())
                            .find(|s| s.name == name)
                            .ok_or_else(|| Refusal("not-found", name.clone()))?;
                        share.access = access.clone();
                        Ok(())
                    })?;
                } else {
                    let source = param_str(&plan, "source")?.to_owned();
                    let path = format!("{POOL_ROOT}/{source}");
                    if !valid_dataset(&source) || plan["path"] != path.as_str() {
                        return Err(Refusal("plan-invalid", source));
                    }
                    run("command-failed", "chgrp", &[GROUP, &path])?;
                    run("command-failed", "chmod", &["2770", &path])?;
                    state.update_durable(|s| {
                        s.shares.retain(|x| x.name != name);
                        s.shares.push(ShareConfig {
                            name: name.clone(),
                            path: path.clone(),
                            source: source.clone(),
                            read_only: false,
                            access: access.clone(),
                            nfs: nfs.clone(),
                        });
                        s.shares.sort_by(|a, b| a.name.cmp(&b.name));
                        Ok(())
                    })?;
                }
                apply(&state)?;
                Ok(json!({ "share": name }))
            })
            .await
            .map_err(|e| Refusal("internal", e.to_string()))?
        })
    }
}

/// `nfs`: absent or null for SMB only, or `{clients, readOnly}`.
fn parse_nfs(params: &Value) -> Result<Option<enzimos_server_protocol::NfsExport>, Refusal> {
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
fn valid_dataset(dataset: &str) -> bool {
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
        let share = self
            .state
            .durable()
            .shares
            .into_iter()
            .find(|s| s.name == name)
            .ok_or_else(|| Refusal("not-found", format!("no share named {name}")))?;
        Ok(
            json!({ "name": name, "source": share.source, "keeps": "The files stay in the dataset." }),
        )
    }

    fn run(&self, plan: Value, _progress: ProgressFn) -> RunFuture {
        let state = self.state.clone();
        Box::pin(async move {
            tokio::task::spawn_blocking(move || {
                let name = param_str(&plan, "name")?.to_owned();
                state.update_durable(|s| {
                    s.shares.retain(|x| x.name != name);
                    Ok(())
                })?;
                apply(&state)?;
                Ok(json!({ "removed": name }))
            })
            .await
            .map_err(|e| Refusal("internal", e.to_string()))?
        })
    }
}

/// The shares for the overview.
pub fn list(state: &StateFiles) -> Vec<Share> {
    let mut configs = state.durable().shares;
    configs.extend(state.runtime().imports.into_iter().flat_map(|i| i.shares));
    configs
        .into_iter()
        .map(|c| Share {
            name: c.name,
            path: c.path,
            source: c.source,
            read_only: c.read_only,
            access: c.access,
            nfs: c.nfs,
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn share(name: &str, read_only: bool, access: &[(&str, ShareLevel)]) -> ShareConfig {
        ShareConfig {
            name: name.into(),
            path: format!("/srv/pools/tank/{name}"),
            source: format!("tank/{name}"),
            read_only,
            nfs: None,
            access: access
                .iter()
                .map(|(u, l)| ShareAccess {
                    user: (*u).into(),
                    level: *l,
                })
                .collect(),
        }
    }

    #[test]
    fn global_settings_require_signing_and_refuse_guests() {
        let conf = render(&[]);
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
        let conf = render(&[
            share(
                "media",
                false,
                &[("anna", ShareLevel::Write), ("ben", ShareLevel::Read)],
            ),
            share("empty", false, &[]),
            share("old", true, &[("anna", ShareLevel::Read)]),
        ]);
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
