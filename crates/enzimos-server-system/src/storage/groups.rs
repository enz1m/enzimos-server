//! Groups of users that shares can grant access to.

use enzimos_server_protocol::ShareGroup;
use serde_json::{Value, json};

use super::access::{View, changes};
use super::param_str;
use super::shares::{self, GUEST};
use super::state::{Durable, Runtime, StateFiles};
use crate::operation::Refusal;
use crate::provider::{ProgressFn, Provider, RunFuture};

const NAME_LIMIT: usize = 40;

/// A display name: 1 to 40 characters without control characters.
pub(crate) fn valid_group_name(name: &str) -> bool {
    name.trim() == name
        && (1..=NAME_LIMIT).contains(&name.chars().count())
        && !name.chars().any(char::is_control)
}

pub(crate) fn valid_group_id(id: &str) -> bool {
    id.len() == 16
        && id
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

fn new_id() -> Result<String, Refusal> {
    let mut bytes = [0u8; 8];
    getrandom::fill(&mut bytes).map_err(|e| Refusal("internal", e.to_string()))?;
    Ok(bytes.iter().map(|b| format!("{b:02x}")).collect())
}

/// Checks a group against the others: its name is free and its members are
/// account names, each listed once.
pub(crate) fn check(group: &ShareGroup, others: &[ShareGroup]) -> Result<(), Refusal> {
    if !valid_group_name(&group.name) {
        return Err(Refusal(
            "request-invalid",
            format!("A group name has 1 to {NAME_LIMIT} characters"),
        ));
    }
    let name = group.name.to_lowercase();
    if others
        .iter()
        .any(|g| g.id != group.id && g.name.to_lowercase() == name)
    {
        return Err(Refusal(
            "name-taken",
            format!("There is already a group called {}", group.name),
        ));
    }
    for (i, member) in group.members.iter().enumerate() {
        if !shares::valid_user(member) || member == GUEST || group.members[..i].contains(member) {
            return Err(Refusal(
                "request-invalid",
                format!("{member} can't be a member"),
            ));
        }
    }
    Ok(())
}

fn put(durable: &mut Durable, group: ShareGroup) {
    durable.groups.retain(|g| g.id != group.id);
    durable.groups.push(group);
    durable
        .groups
        .sort_by_key(|g| (g.name.to_lowercase(), g.id.clone()));
}

fn remove(durable: &mut Durable, id: &str) {
    durable.groups.retain(|g| g.id != id);
    for share in &mut durable.shares {
        share.groups.retain(|g| g.group != id);
    }
}

fn remove_imported(runtime: &mut Runtime, id: &str) {
    for share in runtime.imports.iter_mut().flat_map(|i| i.shares.iter_mut()) {
        share.groups.retain(|g| g.group != id);
    }
}

fn require_accounts(members: &[String]) -> Result<(), Refusal> {
    match members.iter().find(|m| shares::is_ours(m) != Some(true)) {
        Some(stranger) => Err(Refusal(
            "user-not-found",
            format!("{stranger} is not an account on this server"),
        )),
        None => Ok(()),
    }
}

fn requested(params: &Value, groups: &[ShareGroup]) -> Result<ShareGroup, Refusal> {
    let id = match &params["id"] {
        Value::Null => String::new(),
        id => id
            .as_str()
            .filter(|id| groups.iter().any(|g| g.id == *id))
            .ok_or_else(|| Refusal("not-found", "This group no longer exists".into()))?
            .to_owned(),
    };
    let mut members: Vec<String> = serde_json::from_value(params["members"].clone())
        .map_err(|_| Refusal("request-invalid", "members is a list of accounts".into()))?;
    members.sort_unstable();
    let group = ShareGroup {
        id,
        name: param_str(params, "name")?.trim().to_owned(),
        members,
    };
    check(&group, groups)?;
    Ok(group)
}

/// `share-group-set`: `{id?, name, members}` creates a group, or renames one
/// and replaces its members.
pub struct GroupSet {
    pub state: StateFiles,
}

impl Provider for GroupSet {
    fn name(&self) -> &'static str {
        "share-group-set"
    }

    fn plan(&self, params: &Value) -> Result<Value, Refusal> {
        let durable = self.state.durable_checked()?;
        let runtime = self.state.runtime();
        let group = requested(params, &durable.groups)?;
        require_accounts(&group.members)?;
        let current = durable.groups.iter().find(|g| g.id == group.id);
        let without = |list: &[String], other: &[String]| {
            list.iter()
                .filter(|m| !other.contains(m))
                .cloned()
                .collect::<Vec<_>>()
        };
        let had = current.map(|g| g.members.as_slice()).unwrap_or_default();
        let before = View::new(&durable, &runtime);
        let mut next = durable.clone();
        put(&mut next, group.clone());
        Ok(json!({
            "group": {
                "id": current.map(|g| &g.id),
                "name": group.name,
                "from": current.map(|g| &g.name),
                "members": group.members,
                "added": without(&group.members, had),
                "removed": without(had, &group.members),
            },
            "accessChanges": changes(&before, &View::new(&next, &runtime), &shares::logins()),
            "basis": before.digest(),
        }))
    }

    fn run(&self, plan: Value, progress: ProgressFn) -> RunFuture {
        let state = self.state.clone();
        Box::pin(async move {
            tokio::task::spawn_blocking(move || {
                progress("configuring");
                let runtime = state.runtime();
                let (id, before) = state.update_durable(|d| {
                    let before = View::new(d, &runtime);
                    before.require_reviewed(&plan)?;
                    let mut group = requested(&plan["group"], &d.groups)?;
                    require_accounts(&group.members)?;
                    if group.id.is_empty() {
                        group.id = new_id()?;
                    }
                    let id = group.id.clone();
                    put(d, group);
                    Ok((id, before))
                })?;
                shares::apply_access(&state, &before)?;
                Ok(json!({ "id": id }))
            })
            .await
            .map_err(|e| Refusal("internal", e.to_string()))?
        })
    }
}

/// `share-group-remove`: `{id}`. Deletes a group and its entries on shares.
pub struct GroupRemove {
    pub state: StateFiles,
}

impl Provider for GroupRemove {
    fn name(&self) -> &'static str {
        "share-group-remove"
    }

    fn plan(&self, params: &Value) -> Result<Value, Refusal> {
        let id = param_str(params, "id")?;
        let durable = self.state.durable_checked()?;
        let runtime = self.state.runtime();
        let group = durable
            .groups
            .iter()
            .find(|g| g.id == id)
            .ok_or_else(|| Refusal("not-found", "This group no longer exists".into()))?;
        let before = View::new(&durable, &runtime);
        let (mut next, mut next_runtime) = (durable.clone(), runtime.clone());
        remove(&mut next, id);
        remove_imported(&mut next_runtime, id);
        Ok(json!({
            "group": { "id": id, "name": group.name, "members": group.members, "deleted": true },
            "accessChanges": changes(&before, &View::new(&next, &next_runtime), &shares::logins()),
            "basis": before.digest(),
        }))
    }

    fn run(&self, plan: Value, progress: ProgressFn) -> RunFuture {
        let state = self.state.clone();
        Box::pin(async move {
            tokio::task::spawn_blocking(move || {
                progress("configuring");
                let id = param_str(&plan["group"], "id")?.to_owned();
                let runtime = state.runtime();
                let before = state.update_durable(|d| {
                    let before = View::new(d, &runtime);
                    before.require_reviewed(&plan)?;
                    remove(d, &id);
                    Ok(before)
                })?;
                state.update_runtime(|r| {
                    remove_imported(r, &id);
                    Ok(())
                })?;
                shares::apply_access(&state, &before)?;
                Ok(json!({ "removed": id }))
            })
            .await
            .map_err(|e| Refusal("internal", e.to_string()))?
        })
    }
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

    #[test]
    fn names_are_unique_whatever_their_case() {
        let family = group("g1", "Család", &["anna"]);
        let others = [family.clone()];
        assert_eq!(
            check(&group("", "CSALÁD", &[]), &others).unwrap_err().0,
            "name-taken"
        );
        assert!(check(&family, &others).is_ok());
        for bad in ["", " Family", "a\nb", &"x".repeat(41)] {
            assert!(check(&group("", bad, &[]), &[]).is_err(), "{bad:?}");
        }
        assert!(check(&group("", &"é".repeat(40), &[]), &[]).is_ok());
    }

    #[test]
    fn members_are_accounts_listed_once() {
        for members in [&["anna", "anna"][..], &["@wheel"], &["a b"], &[GUEST]] {
            assert!(check(&group("", "Family", members), &[]).is_err());
        }
    }

    #[test]
    fn renaming_keeps_the_shares_and_deleting_removes_them() {
        let mut durable: Durable = serde_json::from_value(json!({
            "groups": [{ "id": "g1", "name": "Family", "members": ["anna"] }],
            "shares": [{
                "name": "photos", "path": "/srv/pools/tank/photos", "source": "tank/photos",
                "readOnly": false, "access": [],
                "groups": [{ "group": "g1", "level": "read" }, { "group": "g2", "level": "read" }],
            }],
        }))
        .unwrap();
        let renamed = requested(
            &json!({ "id": "g1", "name": " Home ", "members": ["ben", "anna"] }),
            &durable.groups,
        )
        .unwrap();
        assert_eq!(renamed, group("g1", "Home", &["anna", "ben"]));
        put(&mut durable, renamed);
        assert_eq!(durable.groups.len(), 1);
        assert_eq!(durable.shares[0].groups[0].group, "g1");
        remove(&mut durable, "g1");
        assert!(durable.groups.is_empty());
        assert_eq!(durable.shares[0].groups.len(), 1);
        assert!(requested(&json!({ "id": "g1", "name": "Home", "members": [] }), &[]).is_err());
    }
}
