//! What each account may do on a share.
//!
//! [`effective`] is the only place that turns a share's entries and the
//! groups into a level. Samba's configuration, the file browser and the
//! dashboard all use its answer.

use enzimos_server_protocol::{
    AccessLevel, AccessReason, EffectiveAccess, GroupAccess, NfsExport, ShareAccess, ShareGroup,
    ShareLevel,
};
use serde::Serialize;
use serde_json::{Value, json};

use super::shares::GUEST;
use super::state::{Durable, Runtime, ShareConfig};
use crate::operation::{Refusal, plan_digest};

fn rank(level: AccessLevel) -> u8 {
    match level {
        AccessLevel::None => 0,
        AccessLevel::Read => 1,
        AccessLevel::Write => 2,
    }
}

fn granted(level: ShareLevel) -> AccessLevel {
    match level {
        ShareLevel::Read => AccessLevel::Read,
        ShareLevel::Write => AccessLevel::Write,
    }
}

/// What everyone may do without signing in; none for a restricted share.
/// A share that also names groups or keeps someone out counts as restricted.
pub fn public_level(share: &ShareConfig) -> Option<ShareLevel> {
    let restricted =
        !share.groups.is_empty() || share.access.iter().any(|a| a.level == AccessLevel::None);
    let level = share.guest.filter(|_| !restricted)?;
    Some(if share.read_only {
        ShareLevel::Read
    } else {
        level
    })
}

/// What `user` may do on `share`, and why.
pub fn effective(share: &ShareConfig, groups: &[ShareGroup], user: &str) -> EffectiveAccess {
    let (level, reason) = decide(share, groups, user);
    let level = if share.read_only && level == AccessLevel::Write {
        AccessLevel::Read
    } else {
        level
    };
    EffectiveAccess {
        user: user.to_owned(),
        level,
        reason,
    }
}

fn decide(share: &ShareConfig, groups: &[ShareGroup], user: &str) -> (AccessLevel, AccessReason) {
    let own = share
        .access
        .iter()
        .find(|a| a.user == user && user != GUEST)
        .map(|a| a.level);
    if let Some(everyone) = public_level(share).map(granted) {
        return match own {
            Some(own) if rank(own) > rank(everyone) => (own, AccessReason::Direct),
            _ => (everyone, AccessReason::Public),
        };
    }
    if let Some(own) = own {
        return (own, AccessReason::Direct);
    }
    let grants: Vec<(AccessLevel, &str)> = share
        .groups
        .iter()
        .filter_map(|entry| {
            let group = groups.iter().find(|g| g.id == entry.group)?;
            (user != GUEST && group.members.iter().any(|m| m == user))
                .then_some((granted(entry.level), group.name.as_str()))
        })
        .collect();
    let Some(best) = grants
        .iter()
        .map(|(level, _)| *level)
        .max_by_key(|l| rank(*l))
    else {
        return (AccessLevel::None, AccessReason::Unlisted);
    };
    let groups = grants
        .into_iter()
        .filter(|(level, _)| *level == best)
        .map(|(_, name)| name.to_owned())
        .collect();
    (best, AccessReason::Groups { groups })
}

/// Everyone a share names, directly or through a group, with their access.
pub fn named(share: &ShareConfig, groups: &[ShareGroup]) -> Vec<EffectiveAccess> {
    let mut names: Vec<&str> = share.access.iter().map(|a| a.user.as_str()).collect();
    for entry in &share.groups {
        let members = groups
            .iter()
            .filter(|g| g.id == entry.group)
            .flat_map(|g| &g.members);
        for member in members {
            if !names.contains(&member.as_str()) {
                names.push(member);
            }
        }
    }
    names
        .into_iter()
        .filter(|name| *name != GUEST)
        .map(|name| effective(share, groups, name))
        .collect()
}

/// Refuses entries that a public share or an NFS export would ignore.
/// Entries a public share already had may stay as they are.
pub fn check_entries(
    guest: Option<ShareLevel>,
    access: &[ShareAccess],
    groups: &[GroupAccess],
    nfs: Option<&NfsExport>,
    current: Option<&ShareConfig>,
) -> Result<(), Refusal> {
    let excludes = access.iter().any(|a| a.level == AccessLevel::None);
    let kept = |entry: &ShareAccess| {
        current.is_some_and(|c| c.guest.is_some() && c.access.contains(entry))
    };
    if guest.is_some() && (!groups.is_empty() || excludes || !access.iter().all(kept)) {
        return Err(Refusal(
            "request-invalid",
            "A public share is open to everyone. Make it restricted to choose people or groups"
                .into(),
        ));
    }
    if nfs.is_some() && (!groups.is_empty() || excludes) {
        return Err(Refusal(
            "request-invalid",
            "NFS has no sign-in, so it would ignore groups and No access. Turn off NFS for this share first"
                .into(),
        ));
    }
    Ok(())
}

/// The shares and groups that decide access at one moment.
#[derive(Clone)]
pub struct View {
    pub shares: Vec<ShareConfig>,
    pub groups: Vec<ShareGroup>,
}

impl View {
    pub fn new(durable: &Durable, runtime: &Runtime) -> Self {
        let imported = runtime.imports.iter().flat_map(|i| &i.shares);
        Self {
            shares: durable.shares.iter().chain(imported).cloned().collect(),
            groups: durable.groups.clone(),
        }
    }

    /// Identifies these settings, so a change runs only against the ones
    /// that were reviewed.
    pub fn digest(&self) -> String {
        plan_digest(&json!({ "shares": self.shares, "groups": self.groups }))
    }

    pub fn require_reviewed(&self, plan: &Value) -> Result<(), Refusal> {
        if plan["basis"] == self.digest().as_str() {
            Ok(())
        } else {
            Err(Refusal(
                "plan-stale",
                "Shares or groups changed since the review. Review it again".into(),
            ))
        }
    }
}

/// One account whose access to a share differs after a change.
#[derive(Debug, PartialEq, Eq, Serialize)]
pub struct Change {
    pub user: String,
    pub share: String,
    pub from: AccessLevel,
    pub to: AccessLevel,
}

/// Whose access differs between `before` and `after`, among `users`.
pub fn changes(before: &View, after: &View, users: &[String]) -> Vec<Change> {
    let level = |view: &View, share: &str, user: &str| {
        view.shares
            .iter()
            .find(|s| s.name == share)
            .map_or(AccessLevel::None, |s| {
                effective(s, &view.groups, user).level
            })
    };
    let mut names: Vec<&str> = before
        .shares
        .iter()
        .chain(&after.shares)
        .map(|s| s.name.as_str())
        .collect();
    names.sort_unstable();
    names.dedup();
    let mut out = Vec::new();
    for share in names {
        for user in users {
            let (from, to) = (level(before, share, user), level(after, share, user));
            if from != to {
                out.push(Change {
                    user: user.clone(),
                    share: share.to_owned(),
                    from,
                    to,
                });
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn group(id: &str, name: &str, members: &[&str]) -> ShareGroup {
        ShareGroup {
            id: id.into(),
            name: name.into(),
            members: members.iter().map(|m| (*m).to_owned()).collect(),
        }
    }

    fn share(access: &[(&str, AccessLevel)], groups: &[(&str, ShareLevel)]) -> ShareConfig {
        let mut share: ShareConfig = serde_json::from_value(json!({
            "name": "photos", "path": "/srv/pools/tank/photos", "source": "tank/photos",
            "readOnly": false, "access": []
        }))
        .unwrap();
        share.access = access
            .iter()
            .map(|(user, level)| ShareAccess {
                user: (*user).into(),
                level: *level,
            })
            .collect();
        share.groups = groups
            .iter()
            .map(|(group, level)| GroupAccess {
                group: (*group).into(),
                level: *level,
            })
            .collect();
        share
    }

    fn level(share: &ShareConfig, groups: &[ShareGroup], user: &str) -> AccessLevel {
        effective(share, groups, user).level
    }

    #[test]
    fn a_user_s_own_entry_wins_over_groups_in_both_directions() {
        let groups = [group("g1", "Family", &["anna", "ben", "carla"])];
        let share = share(
            &[("anna", AccessLevel::Read), ("ben", AccessLevel::None)],
            &[("g1", ShareLevel::Write)],
        );
        assert_eq!(level(&share, &groups, "anna"), AccessLevel::Read);
        assert_eq!(level(&share, &groups, "ben"), AccessLevel::None);
        assert_eq!(level(&share, &groups, "carla"), AccessLevel::Write);
        assert_eq!(level(&share, &groups, "stranger"), AccessLevel::None);
        assert_eq!(
            effective(&share, &groups, "ben").reason,
            AccessReason::Direct
        );
    }

    #[test]
    fn the_highest_group_wins_and_names_the_reason() {
        let groups = [
            group("g1", "Family", &["anna"]),
            group("g2", "Team", &["anna", "ben"]),
            group("g3", "Editors", &["anna"]),
        ];
        let share = share(
            &[],
            &[
                ("g2", ShareLevel::Read),
                ("g1", ShareLevel::Write),
                ("g3", ShareLevel::Write),
            ],
        );
        let anna = effective(&share, &groups, "anna");
        assert_eq!(anna.level, AccessLevel::Write);
        assert_eq!(
            anna.reason,
            AccessReason::Groups {
                groups: vec!["Family".into(), "Editors".into()]
            }
        );
        assert_eq!(level(&share, &groups, "ben"), AccessLevel::Read);
    }

    #[test]
    fn leaving_or_deleting_a_group_takes_its_access_away() {
        let share = share(&[], &[("g1", ShareLevel::Write)]);
        let before = View {
            shares: vec![share.clone()],
            groups: vec![group("g1", "Family", &["anna", "ben"])],
        };
        let left = View {
            shares: vec![share.clone()],
            groups: vec![group("g1", "Family", &["anna"])],
        };
        let deleted = View {
            shares: vec![share],
            groups: vec![],
        };
        let users = ["anna".to_owned(), "ben".to_owned()];
        let lost = |user: &str| Change {
            user: user.into(),
            share: "photos".into(),
            from: AccessLevel::Write,
            to: AccessLevel::None,
        };
        assert_eq!(changes(&before, &left, &users), [lost("ben")]);
        assert_eq!(
            changes(&before, &deleted, &users),
            [lost("anna"), lost("ben")]
        );
    }

    #[test]
    fn a_public_share_lets_everyone_in_and_a_restricted_one_no_guest() {
        let mut share = share(&[("anna", AccessLevel::Write)], &[]);
        assert_eq!(level(&share, &[], GUEST), AccessLevel::None);
        share.guest = Some(ShareLevel::Read);
        assert_eq!(level(&share, &[], GUEST), AccessLevel::Read);
        assert_eq!(level(&share, &[], "ben"), AccessLevel::Read);
        assert_eq!(level(&share, &[], "anna"), AccessLevel::Write);
        assert_eq!(effective(&share, &[], "ben").reason, AccessReason::Public);
    }

    #[test]
    fn conflicting_settings_are_treated_as_restricted() {
        let groups = [group("g1", "Family", &["anna", GUEST])];
        let mut by_group = share(&[], &[("g1", ShareLevel::Read)]);
        by_group.guest = Some(ShareLevel::Write);
        let mut by_user = share(&[("ben", AccessLevel::None)], &[]);
        by_user.guest = Some(ShareLevel::Write);
        for share in [&by_group, &by_user] {
            assert_eq!(public_level(share), None);
            assert_eq!(level(share, &groups, GUEST), AccessLevel::None);
            assert_eq!(level(share, &groups, "ben"), AccessLevel::None);
        }
        assert_eq!(level(&by_group, &groups, "anna"), AccessLevel::Read);
    }

    #[test]
    fn read_only_storage_never_grants_editing() {
        let groups = [group("g1", "Family", &["anna"])];
        let mut share = share(&[("ben", AccessLevel::Write)], &[("g1", ShareLevel::Write)]);
        share.read_only = true;
        assert_eq!(level(&share, &groups, "anna"), AccessLevel::Read);
        assert_eq!(level(&share, &groups, "ben"), AccessLevel::Read);
    }

    #[test]
    fn public_shares_and_nfs_refuse_entries_they_would_ignore() {
        let read = Some(ShareLevel::Read);
        let family = [GroupAccess {
            group: "g1".into(),
            level: ShareLevel::Read,
        }];
        let entry = |level| {
            [ShareAccess {
                user: "anna".into(),
                level,
            }]
        };
        let nfs = NfsExport {
            clients: vec!["192.0.2.0/24".into()],
            read_only: true,
        };
        assert!(check_entries(read, &[], &family, None, None).is_err());
        assert!(check_entries(read, &entry(AccessLevel::None), &[], None, None).is_err());
        assert!(check_entries(read, &entry(AccessLevel::Write), &[], None, None).is_err());
        assert!(check_entries(None, &[], &family, Some(&nfs), None).is_err());
        assert!(check_entries(None, &entry(AccessLevel::None), &[], Some(&nfs), None).is_err());
        assert!(check_entries(read, &[], &[], Some(&nfs), None).is_ok());
        assert!(check_entries(None, &entry(AccessLevel::None), &family, None, None).is_ok());

        let mut open = share(&[("anna", AccessLevel::Write)], &[]);
        open.guest = read;
        assert!(check_entries(read, &entry(AccessLevel::Write), &[], None, Some(&open)).is_ok());
        assert!(check_entries(read, &entry(AccessLevel::Read), &[], None, Some(&open)).is_err());
        open.guest = None;
        assert!(check_entries(read, &entry(AccessLevel::Write), &[], None, Some(&open)).is_err());
    }

    #[test]
    fn a_change_runs_only_against_the_reviewed_settings() {
        let view = View {
            shares: vec![share(&[], &[("g1", ShareLevel::Read)])],
            groups: vec![group("g1", "Family", &["anna"])],
        };
        let plan = json!({ "basis": view.digest() });
        assert!(view.require_reviewed(&plan).is_ok());
        let mut later = view.clone();
        later.groups[0].members.push("ben".into());
        assert_eq!(later.require_reviewed(&plan).unwrap_err().0, "plan-stale");
        assert!(view.require_reviewed(&json!({})).is_err());
    }
}
