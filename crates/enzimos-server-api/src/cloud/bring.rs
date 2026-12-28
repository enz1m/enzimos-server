//! Bringing back what a lost server had: a list that is worked through one by
//! one, goes on after an interruption, and holds up the backups to its place.
use super::*;

const REMIND_SECONDS: i64 = 7 * 86400;
const AWAY_SECONDS: i64 = 60;
const SWEEP_SECONDS: i64 = 3600;

#[derive(Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
enum State {
    Waits,
    Back,
    Kept,
    Failed,
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Item {
    id: String,
    name: Option<String>,
    /// The copy it comes from, when that was made and where it is in there.
    snapshot: String,
    time: Value,
    path: String,
    /// The folder it becomes, as `pool/name`.
    place: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    agreed: String,
    #[serde(default)]
    accept_partial: bool,
    #[serde(default)]
    bytes: Option<u64>,
    /// We have picked app storage but have not dispatched its first copy.
    #[serde(default)]
    resolved_only: bool,
    /// What the backup says about a Smart folder.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    smart: Option<Smart>,
    /// Who had the folder. They are only suggested when somebody shares it again.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    people: Vec<Had>,
    state: State,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    error: Option<String>,
    /// Bytes that the pool needs more.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    missing: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    result: Option<Value>,
    #[serde(default)]
    again: i64,
}

#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(default)]
struct Had {
    name: String,
    edit: bool,
}

#[derive(Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
struct Smart {
    kind: String,
    people: Vec<Person>,
    previous_versions: Option<bool>,
}

#[derive(Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
struct Person {
    uid: String,
    name: String,
    edit: bool,
    number: Option<u32>,
    here: bool,
    other: bool,
}

/// The ID of this person's account here, if it can open shares. A restored
/// account has a new ID, so its name and number decide.
fn account_of(conn: &rusqlite::Connection, person: &Person) -> Result<Option<String>> {
    let row = crate::store::account_by_name(conn, &person.name)?;
    let row = row.filter(|r| {
        person.number.is_some() && !person.other && !r.disabled && r.share_password_at.is_some()
    });
    Ok(row.map(|r| r.uid128))
}

/// Says with each person of a listed folder whether they have an account here.
pub(super) async fn who_is_here(state: &AppState, mut items: Value) -> Result<Value> {
    let check = move |conn: &mut rusqlite::Connection| {
        for item in items.as_array_mut().into_iter().flatten() {
            let people = item.pointer_mut("/smart/people");
            for person in people.and_then(Value::as_array_mut).into_iter().flatten() {
                let who = serde_json::from_value(person.clone()).unwrap_or_default();
                let account = account_of(conn, &who)?;
                person["here"] = json!(account.is_some());
                person["uid"] = json!(account.unwrap_or_default());
            }
        }
        Ok(items)
    };
    state.store.run(check).await
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Bring {
    run: String,
    since: i64,
    /// Set when nothing waits or has failed any more.
    #[serde(default)]
    ended: Option<i64>,
    #[serde(default)]
    reminded: bool,
    /// It ends without the rest, as soon as the copy that runs has stopped.
    #[serde(default)]
    ending: bool,
    items: Vec<Item>,
    /// Lists from before this was noted have none.
    #[serde(default)]
    rest: Option<Rest>,
}

#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(default)]
struct Rest {
    /// In the backup, but only somebody can fetch it from there.
    stayed: Vec<Stayed>,
    /// Names of things without a whole copy.
    unsaved: Vec<String>,
    pools: Vec<String>,
    /// Whether something was left out for another reason: somebody chose so,
    /// or something with its name is here.
    skipped: bool,
}

#[derive(Clone, Serialize, Deserialize)]
struct Stayed {
    id: String,
    name: String,
    path: Option<String>,
    /// When the copy was made that has it.
    #[serde(default)]
    time: Value,
}

impl Rest {
    /// `here` has the IDs of things that are on this server anyway.
    fn new(listed: &[Value], items: &[Item], here: &Value) -> Self {
        let mut rest = Self::default();
        for i in listed {
            let Some(id) = i["id"].as_str() else {
                continue;
            };
            if items.iter().any(|item| item.id == id) {
                continue;
            }
            let has = |key: &str| i[key].is_string();
            let able = has("path") && has("place") && i["unreadable"] != true;
            let name = name_of(id, i["name"].as_str());
            let here = here.as_array().is_some_and(|here| here.contains(&i["id"]));
            if here || (has("snapshot") && able && turn(id).is_some()) {
                rest.skipped = true;
            } else if id.starts_with("pool:") {
                rest.pools.push(name);
            } else if has("snapshot") {
                rest.stayed.push(Stayed {
                    id: id.into(),
                    name,
                    path: i["path"].as_str().map(str::to_owned),
                    time: i["time"].clone(),
                });
            } else {
                rest.unsaved.push(name);
            }
        }
        rest
    }
}

fn name_of(id: &str, name: Option<&str>) -> String {
    let last = id.rsplit([':', '/']).next().unwrap_or_default();
    name.unwrap_or(last).to_owned()
}

/// Something half filled that nobody needs any more, on `pool`.
#[derive(Clone, PartialEq, Serialize, Deserialize)]
pub(super) struct Litter {
    run: String,
    item: String,
    pool: String,
    /// When to try to remove it.
    #[serde(default)]
    at: i64,
}

/// Something that didn't come back, and the copy that has it. No copy is given once it is back.
#[derive(Clone, Serialize, Deserialize)]
pub(super) struct Owed {
    pub(super) item: String,
    name: String,
    copy: String,
    time: Value,
    run: String,
}

#[derive(Deserialize)]
struct Wanted {
    #[serde(default)]
    people: Vec<Person>,
    id: String,
    #[serde(default)]
    place: Option<String>,
    /// Put it beside what is there, with the date of the copy in its name.
    #[serde(default)]
    beside: bool,
    #[serde(default)]
    agreed: String,
}

/// Folders come first: apps and VMs use them.
fn turn(id: &str) -> Option<u8> {
    match id.split_once(':')?.0 {
        "share" | "folder" | "smart" => Some(0),
        "app" | "custom" => Some(1),
        "vm" => Some(2),
        _ => None,
    }
}

/// `name-2026-01-31`, no longer than a folder's name may be.
fn beside(place: &str, time: &Value) -> Option<String> {
    let day = time.as_str()?.get(..10)?;
    let (pool, name) = place.rsplit_once('/')?;
    let short: String = name.chars().take(32 - 1 - day.len()).collect();
    Some(format!("{pool}/{}-{day}", short.trim_end_matches('-')))
}

fn litter_of(run: &str, item: &Item) -> Litter {
    let pool = item.place.split('/').next().unwrap_or_default();
    Litter {
        run: run.into(),
        item: item.id.clone(),
        pool: pool.into(),
        at: 0,
    }
}

fn parity(i: &Item) -> bool {
    i.smart
        .as_ref()
        .is_some_and(|s| matches!(s.kind.as_str(), "parity" | "doubleParity"))
}

impl Bring {
    pub(super) fn new(listed: &Value, wanted: &Value, here: &Value, now: i64) -> Result<Self> {
        let wanted: Vec<Wanted> = serde_json::from_value(wanted.clone()).map_err(|_| invalid())?;
        let listed = listed.as_array().ok_or_else(invalid)?;
        let take = |w: Wanted| {
            let found = listed.iter().find(|i| i["id"] == *w.id)?;
            let text = |key: &str| found[key].as_str().map(str::to_owned);
            let turn = turn(&w.id)?;
            let mut place = w.place.or_else(|| text("place"))?;
            if w.beside {
                // An app can't be there twice.
                (turn != 1).then_some(())?;
                place = beside(&place, &found["time"])?;
            }
            let had = found.pointer("/smart/people").or(found.get("people"));
            let people = had.and_then(|had| Vec::deserialize(had).ok());
            let mut smart = serde_json::from_value::<Smart>(found["smart"].clone()).ok();
            if let Some(s) = &mut smart
                && (s.people != w.people || !s.people.iter().all(|p| p.here && p.number.is_some()))
            {
                s.people.clear();
            }
            if turn == 0 && smart.is_none() {
                smart = Some(Smart {
                    kind: "ordinary".into(),
                    ..Default::default()
                });
            }
            Some(Item {
                name: text("name"),
                snapshot: text("snapshot")?,
                time: found["time"].clone(),
                resolved_only: false,
                bytes: found["bytes"].as_u64(),
                smart,
                people: people.unwrap_or_default(),
                path: text("path")?,
                id: w.id,
                place,
                agreed: w.agreed,
                accept_partial: false,
                state: State::Waits,
                error: None,
                missing: None,
                result: None,
                again: 0,
            })
        };
        let items: Option<Vec<_>> = wanted.into_iter().map(take).collect();
        let mut items = items.filter(|i| !i.is_empty()).ok_or_else(invalid)?;
        let uses = listed.iter().filter_map(|i| i["uses"].as_array()).flatten();
        let vpn = uses.filter(|u| u["kind"] == "vpn");
        let vpn: Vec<_> = vpn.map(|u| u["name"].as_str()).collect();
        // New storage with parity can take hours until it is ready.
        items.sort_by_key(|i| {
            let first = vpn.contains(&i.id.strip_prefix("app:"));
            (turn(&i.id), !first, parity(i))
        });
        Ok(Self {
            run: crate::random::token(),
            since: now,
            ended: None,
            reminded: false,
            ending: false,
            rest: Some(Rest::new(listed, &items, here)),
            items,
        })
    }
    pub(super) fn running(&self) -> bool {
        self.ended.is_none()
    }
    pub(super) fn open(&self) -> bool {
        self.running() && !self.ending
    }
    fn next(&self, now: i64) -> Option<Value> {
        let mut items = self.items.iter();
        let item = items.find(|i| i.state == State::Waits && i.again <= now)?;
        let pool = |i: &Item| i.place.split('/').next().map(str::to_owned);
        let others = self.items.iter().filter(|i| {
            turn(&i.id) == Some(0)
                && i.id != item.id
                && i.state != State::Kept
                && pool(i) == pool(item)
                && !(parity(i) && parity(item))
        });
        let others = others.count();
        let mut folders = serde_json::Map::new();
        if item.id.starts_with("app:") {
            for i in self
                .items
                .iter()
                .filter(|i| i.id.starts_with("smart:") || i.id.starts_with("share:"))
            {
                folders.insert(i.id.clone(), json!(i.place));
            }
        }
        Some(
            json!({"restoredFolders":folders,"shareOnly":item.result.is_some(),"others":others,"smart":item.smart,"run":self.run,"item":item.id,"snapshot":item.snapshot,"path":item.path,"destination":item.place,"agreed":item.agreed,"acceptPartial":item.accept_partial}),
        )
    }
    fn finish(&mut self, id: &str, job: &Value, now: i64) {
        let Some(item) = self.items.iter_mut().find(|i| i.id == id) else {
            return;
        };
        item.error = job["error"].as_str().map(str::to_owned);
        let missing = job["missing"].as_u64().filter(|n| *n > 0);
        item.missing = item.error.as_ref().and(missing);
        item.state = match &item.error {
            None => {
                if let Some(home) = job["data"]["appHome"].as_str()
                    && let Some((_, name)) = item.place.split_once('/')
                {
                    item.place = format!("{home}/{name}");
                    item.resolved_only = true;
                    return;
                }
                let share = item.result.is_none()
                    && job["data"]["shared"] == false
                    && item.smart.as_ref().is_some_and(|s| !s.people.is_empty());
                item.result = Some(job["data"].clone());
                if share {
                    return;
                }
                if job["data"]["needsChoice"] == true {
                    State::Failed
                } else {
                    State::Back
                }
            }
            Some(_) if job["refused"] == true => State::Kept,
            // It goes on when the disk or the pool is there again.
            Some(_) if job["away"] == true || job["gaveWay"] == true => {
                item.again = now + AWAY_SECONDS;
                State::Waits
            }
            Some(_) => State::Failed,
        };
        let done = |i: &Item| matches!(i.state, State::Back | State::Kept);
        if self.items.iter().all(done) {
            self.ended = Some(now);
        }
    }
    /// Tries what failed once more, on another pool if one is given.
    pub(super) fn again(&mut self, args: &Value, litter: &mut Vec<Litter>) -> Result<()> {
        let id = args["item"].as_str();
        let place = args["place"].as_str();
        let mut found = false;
        for item in &mut self.items {
            let open = matches!(item.state, State::Failed | State::Waits);
            if open && id.is_none_or(|id| item.id == id) {
                let accept = args["acceptPartial"] == true;
                if accept
                    && (turn(&item.id) != Some(1)
                        || id.is_none()
                        || place.is_some()
                        || !item
                            .result
                            .as_ref()
                            .is_some_and(|r| r["needsChoice"] == true))
                {
                    return Err(invalid());
                }
                item.accept_partial = accept;
                if let (Some(place), true) = (place, id.is_some()) {
                    let before = litter_of(&self.run, item);
                    item.place = place.to_owned();
                    if turn(&item.id) == Some(0) && item.smart.is_none() {
                        item.smart = Some(Smart {
                            kind: "ordinary".into(),
                            ..Default::default()
                        });
                    }
                    let now = litter_of(&self.run, item);
                    litter
                        .retain(|l| (&l.run, &l.item, &l.pool) != (&now.run, &now.item, &now.pool));
                    if before != now {
                        if let Some(smart) = &mut item.smart {
                            smart.people.clear();
                        }
                        if !item.resolved_only {
                            litter.push(before);
                        }
                    }
                }
                (item.state, item.error, item.again) = (State::Waits, None, 0);
                item.missing = None;
                item.result = None;
                found = true;
            }
        }
        if found { Ok(()) } else { Err(invalid()) }
    }
    /// What to clean up when nothing more comes back.
    pub(super) fn left(&self) -> impl Iterator<Item = Litter> {
        let left = self
            .items
            .iter()
            .filter(|i| i.state != State::Back && !i.resolved_only);
        left.map(|i| litter_of(&self.run, i))
    }
    pub(super) fn view(&self) -> Value {
        json!({"since":self.since,"ended":self.ended,"ending":self.ending,"items":self.items,"rest":self.rest})
    }
}

impl Record {
    /// Backups wait meanwhile: they would replace good copies of what isn't back yet.
    pub(super) fn bringing(&self) -> bool {
        self.bring.as_ref().is_some_and(Bring::running)
    }
    pub(super) fn brought(&mut self, job: &Value, now: i64) {
        let item = self.now_back.take();
        if let (Some(bring), Some(item)) = (&mut self.bring, item) {
            bring.finish(&item, job, now);
            let (ended, ending) = (bring.ended.is_some(), bring.ending);
            if ended {
                self.settle();
            }
            if ending {
                self.end_bring();
            }
        }
    }
    fn settle(&mut self) {
        let Some(bring) = &self.bring else {
            return;
        };
        self.litter.extend(bring.left());
        for i in &bring.items {
            self.owed.retain(|o| o.item != i.id);
            let name = name_of(&i.id, i.name.as_deref());
            let bad = i.result.as_ref().and_then(|r| r["badCount"].as_u64());
            let copy = match i.state {
                State::Back if bad.unwrap_or(0) == 0 => String::new(),
                _ => i.snapshot.clone(),
            };
            self.owed.push(Owed {
                item: i.id.clone(),
                name,
                copy,
                time: i.time.clone(),
                run: bring.run.clone(),
            });
        }
    }
    /// Ends the list. Returns whether a copy has to stop first.
    pub(super) fn end_bring(&mut self) -> Option<bool> {
        let bring = self.bring.as_mut()?;
        if self.now_back.is_some() {
            (bring.ending, self.cancelled) = (true, true);
            return Some(true);
        }
        if bring.running() {
            self.settle();
        }
        self.bring = None;
        Some(false)
    }
    fn sweep(&mut self, now: i64) -> Option<Value> {
        let run = self.litter.iter().find(|l| l.at <= now)?.run.clone();
        let mut left = Vec::new();
        for l in self.litter.iter_mut().filter(|l| l.run == run) {
            l.at = now + SWEEP_SECONDS;
            left.push((&l.item, &l.pool));
        }
        Some(json!({"run":run,"left":left}))
    }
    pub(super) fn swept(&mut self, job: &Value) {
        let gone = job["data"]["gone"].as_array().into_iter().flatten();
        for gone in gone {
            self.litter
                .retain(|l| job["data"]["run"] != l.run || *gone != json!([l.item, l.pool]));
        }
    }
}

/// Accounts can change until a folder is back, so they are looked up last.
async fn with_people(state: &AppState, mut args: Value) -> Result<Value> {
    let Ok(smart) = serde_json::from_value::<Smart>(args["smart"].take()) else {
        return Ok(args);
    };
    args["kind"] = json!(smart.kind);
    if args["shareOnly"] != true {
        return Ok(args);
    }
    let people = smart.people;
    let split = move |conn: &mut rusqlite::Connection| {
        let (mut here, mut absent) = (Vec::new(), Vec::new());
        for person in people {
            match account_of(conn, &person)? {
                Some(uid) if person.here && uid == person.uid => here.push(person),
                _ => absent.push(person.name),
            }
        }
        // The files still name the others, so it can't open for a part of them.
        if !absent.is_empty() {
            here.clear();
        }
        Ok((here, absent))
    };
    let (here, absent) = state.store.run(split).await?;
    (args["people"], args["absent"]) = (json!(here), json!(absent));
    args["previousVersions"] = json!(smart.previous_versions);
    Ok(args)
}

impl Service {
    pub(super) async fn bring_next(
        &self,
        state: &AppState,
        r: &mut Record,
        ids: &[String],
    ) -> Result<bool> {
        let now = state.now();
        for id in ids {
            let t = r.target_mut(Some(id))?;
            let Some(args) = t.bring.as_ref().and_then(|b| b.next(now)) else {
                continue;
            };
            let args = with_people(state, args).await?;
            let t = r.target_mut(Some(id))?;
            t.now_back = args["item"].as_str().map(str::to_owned);
            if let Some(item) = t
                .bring
                .as_mut()
                .and_then(|b| b.items.iter_mut().find(|i| args["item"] == i.id))
            {
                item.resolved_only = false;
            }
            let by = Trigger::Scheduler;
            self.begin_target(state, r, Some(id), "bring", &args, by)
                .await?;
            return Ok(true);
        }
        for id in ids {
            if let Some(args) = r.target_mut(Some(id))?.sweep(now) {
                let by = Trigger::Scheduler;
                self.begin_target(state, r, Some(id), "bring-forget", &args, by)
                    .await?;
                return Ok(true);
            }
        }
        Ok(false)
    }
    pub(super) async fn remind(&self, state: &AppState, r: &mut Record, id: &str) -> Result<()> {
        let now = state.now();
        let t = r.target_mut(Some(id))?;
        let (key, name) = (t.notice("waits"), t.name());
        let Some(bring) = t.bring.as_mut() else {
            return Ok(());
        };
        let due = bring.running() && now >= bring.since + REMIND_SECONDS;
        if due == bring.reminded {
            return Ok(());
        }
        bring.reminded = due;
        self.save(&state.sealer, r)?;
        if !due {
            return crate::inbox::clear(state, key).await;
        }
        let body = format!(
            "Nothing was backed up to {name} for a week, because not everything is back yet. Open Backups to finish that."
        );
        let title = "Backups are waiting".into();
        let level = NotificationLevel::Warning;
        crate::dashboard::condition(state, "backups", &key, level, title, body).await?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_restart_keeps_the_app_home_and_the_folder_it_uses() {
        let items = json!([
            {"id":"smart:old","place":"family/photos","path":"/photos","snapshot":"a"},
            {"id":"app:photos","place":"family/app-photos","path":"/app","snapshot":"a"}
        ]);
        let wanted = json!([{"id":"smart:old"},{"id":"app:photos"}]);
        let mut queue = Bring::new(&items, &wanted, &json!([]), 1).unwrap();
        queue.finish("smart:old", &json!({"data":{"badCount":0}}), 2);
        queue.finish("app:photos", &json!({"data":{"appHome":"chosen"}}), 3);
        let saved = serde_json::to_value(queue).unwrap();
        let queue: Bring = serde_json::from_value(saved).unwrap();
        let next = queue.next(4).unwrap();
        assert_eq!(next["destination"], "chosen/app-photos");
        assert_eq!(next["restoredFolders"]["smart:old"], "family/photos");
        assert!(queue.left().next().is_none());
    }

    #[test]
    fn only_the_reviewed_accounts_can_get_the_folder_after_the_copy() {
        let person = json!({"uid":"local","name":"editor","number":20010,"edit":true,"here":true});
        let item = json!({"id":"smart:1","place":"tank/docs","path":"/docs","snapshot":"a","smart":{"people":[person]}});
        let queue = |listed: Value, users: Value| {
            let wanted = json!([{"id":"smart:1","people":users}]);
            let mut queue = Bring::new(&json!([listed]), &wanted, &Value::Null, 1).unwrap();
            queue.finish("smart:1", &json!({"data":{"shared":false,"badCount":0}}), 2);
            queue.next(3)
        };
        assert_eq!(
            queue(item.clone(), json!([person])).unwrap()["shareOnly"],
            true
        );
        assert!(queue(item.clone(), json!([])).is_none());
        let mut missing = item.clone();
        missing["smart"]["people"][0]["number"] = Value::Null;
        assert!(queue(missing.clone(), missing["smart"]["people"].clone()).is_none());
        let mut changed = item;
        changed["smart"]["people"][0]["uid"] = json!("replacement");
        assert!(queue(changed, json!([person])).is_none());
    }

    #[test]
    fn restore_tracks_pending_and_retained_items() {
        let item = |id: &str, place: &str| json!({"id":id,"name":id,"path":format!("/srv/pools/{place}"),"place":place,"snapshot":"a","time":"2026-01-31T03:00:00Z"});
        let list = json!([
            item("vm:web", "tank/vms/web"), {"id":"app:web","place":"tank/app-web","path":"/a","snapshot":"a","uses":[{"kind":"vpn","name":"tunnel"}]}, item("app:tunnel", "tank/app-tunnel"), item("app:notes", "tank/app-notes"), item("share:Docs", "tank/docs"), item("folder:tank/films", "tank/films"), item("folder:old/x", "old/x")]);
        let wanted = json!([{"id":"vm:web","beside":true},{"id":"app:notes"},{"id":"share:Docs"},{"id":"folder:tank/films","beside":true},{"id":"folder:old/x"}]);
        let mut bring = Bring::new(&list, &wanted, &Value::Null, 10).unwrap();
        assert!(Bring::new(&list, &json!([{"id":"share:Other"}]), &Value::Null, 10).is_err());
        let apps = Bring::new(
            &list,
            &json!([{"id":"app:web","agreed":"x"},{"id":"app:tunnel"}]),
            &Value::Null,
            10,
        );
        let apps = apps.unwrap().items;
        assert_eq!((&*apps[0].id, &*apps[1].agreed), ("app:tunnel", "x"));
        let next = |bring: &Bring, now| {
            let next = bring.next(now)?;
            Some((
                next["item"].as_str()?.to_owned(),
                next["destination"].clone(),
            ))
        };
        let docs = Some(("share:Docs".to_owned(), json!("tank/docs")));
        assert_eq!(next(&bring, 10), docs);
        bring.finish("share:Docs", &json!({"error":"Gone","away":true}), 10);
        let films = next(&bring, 10).unwrap();
        assert_eq!(films.1, "tank/films-2026-01-31");
        bring.finish(&films.0, &json!({"error":"There","refused":true}), 10);
        bring.finish("folder:old/x", &json!({"error":"No room","missing":5}), 10);
        assert_eq!(bring.view()["items"][2]["missing"], 5);
        for (id, place) in [
            ("app:notes", "tank/app-notes"),
            ("vm:web", "tank/vms/web-2026-01-31"),
        ] {
            assert_eq!(next(&bring, 10), Some((id.to_owned(), json!(place))));
            if id == "app:notes" {
                bring.finish(id, &json!({"data":{"badCount":1,"needsChoice":true}}), 10);
                assert!(bring.again(&json!({"item":id}), &mut vec![]).is_ok());
                assert_eq!(next(&bring, 10).unwrap().0, id);
                bring.finish(id, &json!({"data":{"badCount":1,"needsChoice":true}}), 10);
                bring
                    .again(&json!({"item":id,"acceptPartial":true}), &mut vec![])
                    .unwrap();
                assert_eq!(bring.next(10).unwrap()["acceptPartial"], true);
                bring.finish(id, &json!({"data":{"badCount":1}}), 10);
                continue;
            }
            bring.finish(id, &json!({"data":{}}), 10);
        }
        assert_eq!(next(&bring, 10), None);
        assert_eq!(next(&bring, 100), docs);
        bring.finish("share:Docs", &json!({"data":{"files":3,"badCount":1}}), 100);
        assert!(bring.running());
        let mut record = Record::default();
        bring
            .again(
                &json!({"item":"folder:old/x","place":"tank/x"}),
                &mut record.litter,
            )
            .unwrap();
        let left = record.sweep(100).unwrap();
        assert_eq!(left["left"], json!([["folder:old/x", "old"]]));
        assert!(record.sweep(100).is_none());
        record.swept(&json!({"error":"Gone"}));
        assert_eq!(record.sweep(100 + SWEEP_SECONDS), Some(left.clone()));
        record.swept(&json!({"data":{"run":left["run"],"gone":left["left"]}}));
        assert!(record.litter.is_empty());
        assert_eq!(next(&bring, 100).unwrap().1, "tank/x");
        bring.finish("folder:old/x", &json!({"data":{}}), 200);
        assert_eq!((bring.running(), bring.ended), (false, Some(200)));

        record.bring = Some(bring);
        record.settle();
        assert!(
            record
                .owed
                .iter()
                .any(|o| o.item == "share:Docs" && o.copy == "a")
        );
        assert!(
            record
                .owed
                .iter()
                .any(|o| o.item == "app:notes" && o.copy == "a")
        );

        let mut record = Record {
            bring: Some(Bring::new(&list, &wanted, &Value::Null, 10).unwrap()),
            now_back: Some("share:Docs".into()),
            ..Default::default()
        };
        assert_eq!(record.end_bring(), Some(true));
        assert!(record.bringing() && record.cancelled);
        record.brought(&json!({"error":"Cancelled"}), 20);
        assert!(record.bring.is_none());
        assert_eq!(record.litter.len(), 5);
        assert_eq!(record.owed.iter().filter(|o| o.copy == "a").count(), 5);
        what_stays_in_the_backup_is_told_at_the_end();
    }

    fn what_stays_in_the_backup_is_told_at_the_end() {
        let list = json!([
            {"id":"share:docs","name":"docs","path":"/srv/pools/tank/docs","place":"tank/docs","snapshot":"a"},
            {"id":"smart:1","name":"photos","path":"/run/pools/1/f1","snapshot":"a","time":"2026-01-30T03:00:00Z"},
            {"id":"smart:2","name":"music","path":"/run/pools/1/f2","place":"smart/music","snapshot":"a"},
            {"id":"share:films","name":null},
            {"id":"pool:old","name":"old"},
        ]);
        let wanted = json!([{"id":"smart:2","place":"tank/music"}, {"id":"share:docs"}]);
        let bring = Bring::new(&list, &wanted, &Value::Null, 10).unwrap();
        let request = bring.next(10).unwrap();
        assert_eq!(request["path"], "/run/pools/1/f2");
        assert_eq!(request["destination"], "tank/music");
        let mut saved = serde_json::to_value(&bring).unwrap();
        let bring: Bring = serde_json::from_value(saved.clone()).unwrap();
        assert_eq!(
            bring.view()["rest"],
            json!({"stayed":[{"id":"smart:1","name":"photos","path":"/run/pools/1/f1","time":"2026-01-30T03:00:00Z"}],"unsaved":["films"],"pools":["old"],"skipped":false})
        );
        saved.as_object_mut().unwrap().remove("rest");
        let earlier: Bring = serde_json::from_value(saved).unwrap();
        assert!(earlier.view()["rest"].is_null());
    }
}
