//! Bounded protocol for the pinned Samba VFS module. The request names only a
//! folder and an authenticated session. There is no client-supplied path.
use super::super::{Result, invalid, linux::command, require};
use crate::operation::valid_id;
use crate::storage::shares;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Request {
    pub folder: String,
    pub session: u64,
    pub uid: u32,
    pub sid: String,
    data_write: bool,
    deletes: bool,
    /// The connection stays open for many edits and reads.
    pub(super) standing: bool,
    pub commands: u32,
    pub edits: u32,
    pub bytes: usize,
}

fn local_sid(s: &str) -> bool {
    let Some(s) = s.strip_prefix("S-1-5-21-") else {
        return false;
    };
    let mut ids = s.split('-');
    (0..4).all(|_| {
        ids.next()
            .is_some_and(|id| id.parse::<u32>().is_ok_and(|n| n.to_string() == id))
    }) && ids.next().is_none()
}

fn parse_account(passwd: &str, pdb: &str, name: &str) -> Result<(u32, String)> {
    let fields = passwd.trim_end().split(':').collect::<Vec<_>>();
    require(
        fields.len() == 7
            && fields[0] == name
            && fields[4] == shares::COMMENT
            && !passwd.trim_end().contains('\n'),
        "not a managed Samba user",
    )?;
    let uid = fields[2].parse::<u32>().map_err(invalid)?;
    require((20000..=29999).contains(&uid), "unexpected Samba UID")?;
    let field = |key: &str| {
        let mut values = pdb
            .lines()
            .filter_map(|line| line.split_once(':'))
            .filter(|(k, _)| k.trim() == key)
            .map(|(_, v)| v.trim());
        let v = values
            .next()
            .ok_or_else(|| invalid("missing Samba field"))?;
        require(values.next().is_none(), "ambiguous Samba account")?;
        Ok(v)
    };
    let sid = field("User SID")?;
    require(
        field("Unix username")? == name && local_sid(sid) && !field("Account Flags")?.contains('D'),
        "unavailable Samba account",
    )?;
    Ok((uid, sid.to_owned()))
}

impl Request {
    pub fn parse(line: &str) -> Result<Self> {
        require(
            line.len() < 384
                && line.ends_with('\n')
                && line[..line.len() - 1]
                    .bytes()
                    .all(|c| c.is_ascii_graphic() || c == b' '),
            "invalid Smart frame",
        )?;
        let parts = line.trim_end_matches('\n').split(' ').collect::<Vec<_>>();
        let [kind, folder, session, uid, sid, commands, edits, bytes] = parts.as_slice() else {
            return Err(invalid("invalid Smart fields"));
        };
        require(
            matches!(*kind, "SP1" | "SPW" | "SPD" | "SPL"),
            "invalid Smart opcode",
        )?;
        let request = Self {
            data_write: *kind == "SPW",
            deletes: *kind == "SPD",
            standing: *kind == "SPL",
            folder: folder.to_string(),
            session: session.parse().map_err(invalid)?,
            uid: uid.parse().map_err(invalid)?,
            sid: sid.to_string(),
            commands: commands.parse().map_err(invalid)?,
            edits: edits.parse().map_err(invalid)?,
            bytes: bytes.parse().map_err(invalid)?,
        };
        require(
            valid_id(folder)
                && local_sid(sid)
                && request.session != 0
                && (20000..=29999).contains(&request.uid)
                && (1..=16).contains(&request.commands)
                && request.edits <= request.commands
                && (!(request.data_write || request.deletes)
                    || (request.commands == 1 && request.edits == 1))
                && (!request.deletes || request.bytes == 0)
                && request.bytes <= super::admission::MAX_PAYLOAD
                && (request.edits != 0 || request.bytes == 0),
            "invalid Smart identity or request size",
        )?;
        Ok(request)
    }

    /// Extent paths one request can change besides the data it writes. Include
    /// both partially covered 128 KiB compression clusters, even on a one-byte
    /// overwrite. Btrfs removes a replaced or deleted file in bounded steps
    /// that refill from the global reserve, so its size does not matter here.
    pub(super) fn displacement(&self) -> u64 {
        if self.edits == 0 {
            0
        } else {
            ((self.bytes as u64).div_ceil(128 << 10) + 2) * 32
        }
    }

    /// The same person, asking to change files.
    pub(super) fn editing(&self) -> Self {
        Self {
            edits: 1,
            ..self.clone()
        }
    }

    pub(super) fn can_allocate_data(&self) -> bool {
        self.data_write || self.commands > 1
    }

    /// One file or empty folder goes away and nothing is written.
    pub(super) fn deletes(&self) -> bool {
        self.deletes
    }

    /// The caller independently checks the installation, grant epoch,
    /// enabled account UUID and current readiness binding under Store.
    pub fn matches_account(&self, name: &str) -> Result<bool> {
        require(shares::valid_user(name), "invalid share login")?;
        let passwd = command("getent", &["passwd", name])?;
        let pdb = command("pdbedit", &["-L", "-v", "-u", name])?;
        let (uid, sid) = parse_account(&passwd, &pdb, name)?;
        Ok(self.uid == uid && self.sid == sid)
    }
}

impl Request {
    pub(in super::super) fn restore(folder: &str, account: &str) -> Result<Self> {
        require(
            valid_id(folder) && shares::valid_user(account),
            "invalid restore identity",
        )?;
        let passwd = command("getent", &["passwd", account])?;
        let pdb = command("pdbedit", &["-L", "-v", "-u", account])?;
        let (uid, sid) = parse_account(&passwd, &pdb, account)?;
        Ok(Self {
            folder: folder.into(),
            uid,
            sid,
            session: u64::MAX,
            data_write: true,
            deletes: false,
            standing: false,
            commands: 32,
            edits: 32,
            bytes: super::admission::MAX_PAYLOAD,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    const FRAME: &str =
        "SP1 0123456789abcdef0123456789abcdef 11 20000 S-1-5-21-3-4-5-6 3 2 8388608\n";
    #[test]
    fn standalone_writes_reserve_reclaim_paths_as_well_as_the_range() {
        let wire = FRAME.replace("SP1", "SPW");
        assert!(Request::parse(&wire).is_err());
        assert!(Request::parse(&wire.replace("3 2 ", "1 0 ")).is_err());
        let w = Request::parse(&wire.replace("3 2 8388608", "1 1 1")).unwrap();
        assert_eq!(w.displacement(), 96);
    }
    #[test]
    fn reject_ambiguous_frames_and_unbounded_compounds() {
        let r = Request::parse(FRAME).unwrap();
        assert_eq!(r.edits, 2);
        for (old, new) in [
            (" 11 ", " 0 "),
            (" 20000 ", " 0 "),
            ("21-3", "21-03"),
            ("3 2 ", "17 2 "),
            ("3 2 ", "1 2 "),
            ("3 2 ", "3 0 "),
            ("8388608", "8388609"),
            ("\n", ""),
            ("\n", "\nDONE\n"),
        ] {
            assert!(Request::parse(&FRAME.replace(old, new)).is_err(), "{new}");
        }
    }
    #[test]
    fn require_a_single_enabled_managed_local_sid() {
        let passwd = format!(
            "anna:x:20000:100:{}:/nonexistent:/usr/bin/nologin",
            shares::COMMENT
        );
        let pdb = "Unix username: anna\nAccount Flags: [U ]\nUser SID: S-1-5-21-3-4-5-6\n";
        assert_eq!(
            parse_account(&passwd, pdb, "anna").unwrap(),
            (20000, "S-1-5-21-3-4-5-6".into())
        );
        for bad in [
            pdb.repeat(2),
            pdb.replace("anna", "eve"),
            pdb.replace("[U ", "[DU"),
            pdb.replace("-21-", "-19-"),
        ] {
            assert!(parse_account(&passwd, &bad, "anna").is_err());
        }
    }
}
