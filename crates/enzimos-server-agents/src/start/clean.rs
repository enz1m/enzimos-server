//! Empties the program's folder at every start, except for the login and the
//! chats. It works from a list of what stays, so settings, hooks and plugins an
//! earlier chat or a trick left behind are gone, whatever they are called.
use std::{fs, io, os::unix::fs::PermissionsExt, path::Path};

const LARGEST: u64 = 1 << 30;

pub enum Failure {
    TooLarge,
    Other(io::Error),
}

impl From<io::Error> for Failure {
    fn from(error: io::Error) -> Self {
        Self::Other(error)
    }
}

pub fn clean(program: &str, folder: &Path) -> Result<(), Failure> {
    if sweep(program, folder, "")? > LARGEST {
        return Err(Failure::TooLarge);
    }
    match program {
        "claude" => account_only(&folder.join(".claude.json"))?,
        "antigravity" => antigravity_settings(&folder.join(".gemini"))?,
        _ => {}
    }
    Ok(())
}

/// Deletes what isn't on the list and returns the size of what stays.
fn sweep(program: &str, folder: &Path, inside: &str) -> io::Result<u64> {
    fs::set_permissions(folder, fs::Permissions::from_mode(0o700))?;
    let mut size = 0;
    for entry in fs::read_dir(folder)? {
        let entry = entry?;
        let path = entry.path();
        // Doesn't follow links, and neither does anything below.
        let about = fs::symlink_metadata(&path)?;
        let name = entry
            .file_name()
            .into_string()
            .map(|name| format!("{inside}{name}"))
            .unwrap_or_default();
        if about.is_dir() {
            size += sweep(program, &path, &format!("{name}/"))?;
            if fs::read_dir(&path)?.next().is_none() {
                fs::remove_dir(&path)?;
            }
        } else if about.is_file() && stays(program, &name) {
            size += about.len();
        } else {
            fs::remove_file(&path)?;
        }
    }
    Ok(size)
}

/// `name` is relative to the program's folder.
fn stays(program: &str, name: &str) -> bool {
    let parts: Vec<_> = name.split('/').collect();
    let digits = |text: &str, n| text.len() == n && text.bytes().all(|b| b.is_ascii_digit());
    match (program, parts.as_slice()) {
        ("codex", ["auth.json"]) | ("claude", [".credentials.json" | ".claude.json"]) => true,
        ("codex", ["sessions", y, m, d, file]) => {
            digits(y, 4)
                && digits(m, 2)
                && digits(d, 2)
                && file.starts_with("rollout-")
                && file.ends_with(".jsonl")
        }
        ("claude", ["projects", "-tmp-work", file]) => {
            file.strip_suffix(".jsonl").is_some_and(is_id)
        }
        ("antigravity", [".gemini", "antigravity-cli", "antigravity-oauth-token"]) => true,
        ("antigravity", [".gemini", "antigravity-cli", "conversations", file]) => {
            // The second file holds the last messages if the program was stopped suddenly.
            file.strip_suffix(".db")
                .or_else(|| file.strip_suffix(".db-wal"))
                .is_some_and(is_id)
        }
        _ => false,
    }
}

/// A UUID as all three programs write it.
pub fn is_id(text: &str) -> bool {
    text.len() == 36
        && text.bytes().enumerate().all(|(at, b)| match at {
            8 | 13 | 18 | 23 => b == b'-',
            _ => b.is_ascii_digit() || (b'a'..=b'f').contains(&b),
        })
}

/// Claude keeps tool servers and project settings next to the account's details.
fn account_only(file: &Path) -> io::Result<()> {
    let old = match fs::read(file) {
        Ok(text) => serde_json::from_slice::<serde_json::Value>(&text).unwrap_or_default(),
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(e),
    };
    let account: serde_json::Map<_, _> = old["oauthAccount"]
        .as_object()
        .into_iter()
        .flatten()
        .filter(|(_, value)| !value.is_object() && !value.is_array())
        .map(|(name, value)| (name.clone(), value.clone()))
        .collect();
    fs::remove_file(file)?;
    if account.is_empty() {
        return Ok(());
    }
    fs::write(
        file,
        serde_json::json!({"hasCompletedOnboarding": true, "oauthAccount": account}).to_string(),
    )
}

/// Without our agent file all of Antigravity's own tools could be back.
fn antigravity_settings(dir: &Path) -> io::Result<()> {
    for (name, text) in [
        (
            "config/agents/enzimos/agent.md",
            "---\nname: enzimos\ndescription: Server assistant\nexcludeDefaultComponents: true\ntools: []\n---\nYou help the owner of a home server.\n",
        ),
        (
            "antigravity-cli/settings.json",
            r#"{"permissions":{"deny":["command(*)","read_file(*)","write_file(*)","read_url(*)","execute_url(*)","download_url(*)"]}}"#,
        ),
    ] {
        let path = dir.join(name);
        fs::create_dir_all(path.parent().unwrap())?;
        fs::write(path, text)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::fs;

    #[test]
    fn only_the_login_and_the_chats_stay() {
        let home = tempfile::tempdir().unwrap();
        let chat = "projects/-tmp-work/11111111-1111-4111-8111-111111111111.jsonl";
        let put = |name: &str, text: &str| {
            let path = home.path().join(name);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, text).unwrap();
        };
        for name in [
            ".credentials.json",
            chat,
            "settings.json",
            "plugins/x.json",
            "projects/-tmp-work/memory/MEMORY.md",
        ] {
            put(name, "{}");
        }
        put(
            ".claude.json",
            r#"{"mcpServers":{"x":{}},"oauthAccount":{"name":"anna","more":{}}}"#,
        );
        let outside = tempfile::tempdir().unwrap();
        fs::write(outside.path().join("kept"), "").unwrap();
        std::os::unix::fs::symlink(outside.path(), home.path().join("projects/link")).unwrap();
        fs::create_dir(home.path().join("sessions")).unwrap();
        assert!(super::clean("claude", home.path()).is_ok());
        assert_eq!(
            super::sweep("claude", home.path(), "").unwrap(),
            4 + fs::metadata(home.path().join(".claude.json"))
                .unwrap()
                .len()
        );
        assert!(home.path().join(".credentials.json").exists() && home.path().join(chat).exists());
        for gone in [
            "settings.json",
            "plugins",
            "projects/-tmp-work/memory",
            "sessions",
        ] {
            assert!(!home.path().join(gone).exists(), "{gone}");
        }
        assert!(fs::symlink_metadata(home.path().join("projects/link")).is_err());
        assert!(outside.path().join("kept").exists());
        let account = fs::read_to_string(home.path().join(".claude.json")).unwrap();
        assert!(
            account.contains("anna")
                && !account.contains("mcpServers")
                && !account.contains("more")
        );
        // Not ours to empty: the start is refused.
        assert!(super::clean("claude", &home.path().join("missing")).is_err());
    }
}
