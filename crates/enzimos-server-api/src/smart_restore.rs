//! An encrypted backup may propose access, but only the administrator's
//! reviewed import can grant it. Pending access is local to this setup.
use crate::{
    error::{Error, Result},
    store,
};
use rusqlite::{Connection, OptionalExtension, params};
use serde_json::{Value, json};

pub const SCHEMA:&str = "
CREATE TABLE IF NOT EXISTS pending_smart_pools(pool TEXT PRIMARY KEY, saved TEXT NOT NULL);
CREATE TABLE IF NOT EXISTS pending_smart_people(pool TEXT REFERENCES pending_smart_pools ON DELETE CASCADE,
    uid TEXT, PRIMARY KEY(pool,uid));
CREATE TRIGGER IF NOT EXISTS invalidate_smart_person AFTER UPDATE OF
    name,role,disabled,password_hash,totp_secret,share_password_sealed ON accounts
WHEN OLD.name IS NOT NEW.name OR OLD.role IS NOT NEW.role OR OLD.disabled IS NOT NEW.disabled
    OR OLD.password_hash IS NOT NEW.password_hash OR OLD.totp_secret IS NOT NEW.totp_secret
    OR OLD.share_password_sealed IS NOT NEW.share_password_sealed
BEGIN DELETE FROM pending_smart_people WHERE uid=OLD.uid128; END;
CREATE TRIGGER IF NOT EXISTS forget_smart_person AFTER DELETE ON accounts
BEGIN DELETE FROM pending_smart_people WHERE uid=OLD.uid128; END;";

fn changed() -> Error {
    Error::bad_request("share-changed", "Review the folders and people again.")
}
fn rows(v: &Value) -> impl Iterator<Item = &Value> {
    v.as_array().into_iter().flatten()
}

pub fn stage(db: &Connection, api: &Value) -> Result<()> {
    for mut saved in rows(&api["smartPools"]).cloned() {
        let pool = saved["pool"].as_str().ok_or_else(changed)?.to_owned();
        let mut allowed = std::collections::BTreeSet::new();
        for folder in saved["folders"].as_array_mut().ok_or_else(changed)? {
            for person in folder["people"].as_array_mut().ok_or_else(changed)? {
                let name = person["name"].as_str().ok_or_else(changed)?;
                let matched = person["uid"].as_str().is_some_and(|id| !id.is_empty())
                    && rows(&api["accounts"])
                        .filter(|a| a["uid"] == person["uid"])
                        .count()
                        == 1
                    && rows(&api["accounts"])
                        .any(|a| a["name"] == name && a["uid"] == person["uid"]);
                let account = store::account_by_name(db, name)?
                    .filter(|a| matched && !a.disabled && a.share_password_at.is_some());
                person["uid"] = if let Some(a) = account {
                    allowed.insert(a.uid128.clone());
                    json!(a.uid128)
                } else {
                    Value::Null
                };
            }
        }
        db.execute(
            "INSERT INTO pending_smart_pools VALUES(?1,?2)",
            params![pool, saved.to_string()],
        )?;
        for uid in allowed {
            db.execute(
                "INSERT INTO pending_smart_people VALUES(?1,?2)",
                params![pool, uid],
            )?;
        }
    }
    Ok(())
}

fn pending(db: &Connection, pool: &str) -> Result<Option<Value>> {
    let Some(raw) = db
        .query_row(
            "SELECT saved FROM pending_smart_pools WHERE pool=?1",
            [pool],
            |r| r.get::<_, String>(0),
        )
        .optional()?
    else {
        return Ok(None);
    };
    let mut saved: Value = serde_json::from_str(&raw).map_err(Error::internal)?;
    for folder in saved["folders"].as_array_mut().ok_or_else(changed)? {
        for p in folder["people"].as_array_mut().ok_or_else(changed)? {
            let name = p["name"].as_str().ok_or_else(changed)?;
            let valid: bool = db.query_row(
                "SELECT EXISTS(SELECT 1 FROM pending_smart_people p JOIN accounts a ON a.uid128=p.uid
                 WHERE p.pool=?1 AND p.uid=?2 AND a.name=?3 AND a.disabled=0 AND a.share_password_at IS NOT NULL)",
                params![pool,p["uid"].as_str(),name], |r|r.get(0))?;
            if !valid {
                p["uid"] = Value::Null;
            }
        }
    }
    Ok(Some(saved))
}

fn offer(saved: &Value, found: &Value) -> Value {
    let mut folders = vec![];
    let mut skipped = vec![];
    let mut omitted = std::collections::BTreeSet::new();
    for f in rows(&saved["folders"]) {
        let key = &f["identity"];
        let name = &key["name"];
        if saved["name"] != found["name"]
            || !rows(&found["identities"]).any(|i| i == key)
            || rows(&found["recovery"]["closed"]).any(|n| n == name)
            || rows(&found["recovery"]["older"]).any(|n| n == name)
        {
            skipped.push(name.clone());
            continue;
        }
        let mut people = vec![];
        for p in rows(&f["people"]) {
            if p["uid"].is_string() {
                people.push(p.clone());
            } else if let Some(name) = p["name"].as_str() {
                omitted.insert(name);
            }
        }
        if !people.is_empty() && f["share"].is_string() {
            folders.push(json!({"identity":key,"people":people,"previousVersions":f["previousVersions"],"share":f["share"]}));
        } else if rows(&f["people"]).next().is_some() {
            skipped.push(name.clone());
        }
    }
    let mut result =
        json!({"name":saved["name"],"folders":folders,"skipped":skipped,"omitted":omitted});
    result["digest"] = json!(crate::config_backup::sha256_hex(
        result.to_string().as_bytes()
    ));
    result
}

pub async fn found(store: &store::Store, mut data: Value) -> Result<Value> {
    store
        .run(move |db| {
            for pool in data["pools"].as_array_mut().into_iter().flatten() {
                if pool["fresh"] == true
                    && pool["locked"] == false
                    && pool["problem"].is_null()
                    && let Some(id) = pool["pool"].as_str()
                    && let Some(saved) = pending(db, id)?
                {
                    pool["restore"] = offer(&saved, pool);
                }
            }
            Ok(data)
        })
        .await
}

// Replace all browser-supplied authority. Bind the choice to the people and
// folder identities actually displayed, and check again at submission.
pub async fn prepare(state: &crate::AppState, params: &mut Value) -> Result<()> {
    params
        .as_object_mut()
        .ok_or_else(changed)?
        .remove("restoredAccess");
    if let Some(token) = params.get("restoreShares") {
        let id = params["revision"]["pool"]
            .as_str()
            .ok_or_else(changed)?
            .to_owned();
        let data = state
            .system
            .call(crate::system::Call::Query {
                name: "smart-pool-found".into(),
                params: json!({}),
            })
            .await?;
        let found = rows(&data["pools"])
            .find(|p| {
                p["revision"] == params["revision"]
                    && p["fresh"] == true
                    && p["problem"].is_null()
                    && p["locked"] == false
            })
            .ok_or_else(changed)?;
        let saved = state
            .store
            .run(move |db| pending(db, &id))
            .await?
            .ok_or_else(changed)?;
        let review = offer(&saved, found);
        if !token.is_string() || token != &review["digest"] {
            return Err(changed());
        }
        params["restoredAccess"] = review;
    }
    Ok(())
}

pub async fn consume(store: &store::Store, id: String) -> Result<()> {
    store
        .run(move |db| {
            db.execute("DELETE FROM pending_smart_pools WHERE pool=?1", [id])?;
            Ok(())
        })
        .await
}

#[tokio::test]
async fn only_unchanged_people_and_folders_are_offered_once() {
    let store = store::Store::in_memory().unwrap();
    let item = json!({"name":"notes","id":"original","uuid":"original-subvolume"});
    let api = json!({"accounts":[{"uid":"before","name":"anna"}],"smartPools":[{"pool":"first","name":"duo","folders":[
        {"identity":item,"share":"notes","previousVersions":true,"people":[{"name":"anna","uid":"before","edit":true},{"name":"missing","uid":"gone","edit":false}]}
    ]}]});
    store
        .run(move |db| {
            let id =
                store::insert_account(db, "anna", enzimos_server_protocol::Role::Admin, "hash", 1)?;
            store::set_share_password_at(db, id, Some(1), Some(b"sealed"))?;
            stage(db, &json!({}))?;
            stage(db, &api)
        })
        .await
        .unwrap();
    let mut scan = json!({"pools":[{"fresh":true,"pool":"first","name":"duo","locked":false,"identities":[item]}]});
    let reviewed = found(&store, scan.clone()).await.unwrap();
    let review = &reviewed["pools"][0]["restore"];
    assert_eq!(review["omitted"], json!(["missing"]));
    assert_eq!(review["folders"][0]["people"][0]["edit"], true);
    assert_ne!(review["folders"][0]["people"][0]["uid"], "before");
    for (field, val) in [
        ("pool", json!("other")),
        ("fresh", json!(false)),
        ("locked", json!(true)),
    ] {
        let mut other = scan.clone();
        other["pools"][0][field] = val;
        assert!(found(&store, other).await.unwrap()["pools"][0]["restore"].is_null());
    }
    scan["pools"][0]["identities"][0]["uuid"] = json!("replacement");
    assert_eq!(
        found(&store, scan.clone()).await.unwrap()["pools"][0]["restore"]["skipped"],
        json!(["notes"])
    );
    scan["pools"][0]["identities"][0] = item;
    store
        .run(|db| {
            db.execute_batch("UPDATE accounts SET disabled=1; UPDATE accounts SET disabled=0;")?;
            Ok(())
        })
        .await
        .unwrap();
    let changed = found(&store, scan.clone()).await.unwrap();
    assert_eq!(
        changed["pools"][0]["restore"]["omitted"],
        json!(["anna", "missing"])
    );
    assert_eq!(changed["pools"][0]["restore"]["folders"], json!([]));
    consume(&store, "first".into()).await.unwrap();
    assert!(found(&store, scan).await.unwrap()["pools"][0]["restore"].is_null());
}

#[tokio::test]
async fn failed_import_keeps_the_offer_across_restart_until_a_confirmed_import() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("settings.db");
    let id = crate::operations::new_id();
    for outcome in ["queued", "failed", "cancelled", "completed", "completed"] {
        let system = std::sync::Arc::new(crate::system::FixedSystem::default());
        let mut state = crate::AppState::for_tests(None)
            .0
            .with_system(system.clone());
        state.store = store::Store::open(&path).unwrap();
        if outcome == "queued" {
            state
                .store
                .run(|db| stage(db, &json!({"smartPools":[{"pool":"first","folders":[]}]})))
                .await
                .unwrap();
        }
        system.set(
            "status",
            json!({
                "id":id, "operation":"smart-pool-import", "state":outcome,
                "plan":{"params":{"revision":{"pool":"first"}}}, "planSha256":"digest",
                "progress":"", "result":null
            }),
        );
        crate::operations::status(&state, id.clone()).await.unwrap();
        let saved = state.store.run(|db| pending(db, "first")).await.unwrap();
        assert_eq!(saved.is_some(), outcome != "completed");
    }
}
