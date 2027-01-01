//! The dashboard pages that an answer or a section of the guide can open. They come from the
//! guide and the server's own lists, never from what the model writes.

use std::time::Duration;

use enzimos_server_protocol::{AssistantLink, AssistantPage as Page, Role};
use serde_json::{Value, json};

use super::{Item, tools};
use crate::AppState;
use crate::operations::Caller;
use crate::sandboxes;

const MOST: usize = 3;
/// A disk that doesn't answer must not hold back the answer.
const PATIENCE: Duration = Duration::from_secs(2);

/// Something that has a name in the dashboard.
pub(super) struct Named {
    pub target: String,
    pub name: String,
}

/// For the answer `text` to the question that `turn` begins with: what it looked at.
pub(super) async fn of(
    state: &AppState,
    who: &Caller,
    turn: &[Item],
    text: &str,
) -> Vec<AssistantLink> {
    let mut asked = question(turn).to_owned();
    let looks = || turn.iter().filter(|item| item.kind == "look");
    let used = |tool: &str| looks().any(|item| item.data["tool"] == tool);
    for about in looks().filter_map(|item| item.data["about"].as_str()) {
        asked.push('\n');
        asked.push_str(about);
    }
    let known = tools::known(state, used("get_apps"), used("get_storage"));
    let known = tokio::time::timeout(PATIENCE, known).await;
    let (apps, pools) = known.unwrap_or_default();
    let mut links = Vec::new();
    // A report of lost access and a request to revoke it can sound alike.
    // Keep the exact share reachable even when the answer only states facts.
    if may_see(who.signed_in.account.role, Page::Shares)
        && looks().any(super::talk::about_access)
        && let Ok(Some((_, share))) =
            tokio::time::timeout(PATIENCE, tools::removal_guide(state, question(turn))).await
    {
        links.push(to(Page::Shares, &share));
    }
    for (page, known) in [(Page::App, apps), (Page::Pool, pools)] {
        let mut named = meant(&known, &asked);
        if named.is_empty() {
            named = meant(&known, text);
            // An answer that lists several is about none of them.
            named.truncate(if named.len() == 1 { 1 } else { 0 });
        }
        links.extend(named.into_iter().map(|one| to(page, one)));
    }
    if used("get_backups") {
        links.push(only(Page::Backups));
    }
    tidy(who.signed_in.account.role, links)
}

/// Adds the links to sections of the guide that answer `turn`.
pub(super) async fn complete(state: &AppState, who: &Caller, turn: &[Item], guides: &mut [Value]) {
    let pages = |guide: &Value| -> Vec<Page> {
        serde_json::from_value(guide["pages"].clone()).unwrap_or_default()
    };
    let mut shares = Value::Null;
    if guides.iter().flat_map(pages).any(in_files) {
        let visible = crate::files::visible_shares(state, &who.signed_in);
        let visible = tokio::time::timeout(PATIENCE, visible).await;
        shares = visible.ok().and_then(Result::ok).unwrap_or_default();
    }
    let role = who.signed_in.account.role;
    for guide in guides {
        // Only a confirmed request to remove one person's access sets this flag.
        if guide["removePerson"] == true
            && may_see(role, Page::Shares)
            && let Ok(Some((text, share))) =
                tokio::time::timeout(PATIENCE, tools::removal_guide(state, question(turn))).await
        {
            guide["text"] = text.into();
            guide["links"] = json!([to(Page::Shares, &share)]);
            continue;
        }
        let text = guide["text"].as_str().unwrap_or_default();
        let links = from_guide(role, question(turn), text, &pages(guide), &shares);
        guide["links"] = json!(links);
    }
}

fn question(turn: &[Item]) -> &str {
    let first = turn.first();
    first
        .and_then(|item| item.data["text"].as_str())
        .unwrap_or_default()
}

fn only(page: Page) -> AssistantLink {
    AssistantLink {
        page,
        target: None,
        name: None,
    }
}

fn to(page: Page, one: &Named) -> AssistantLink {
    AssistantLink {
        page,
        target: Some(one.target.clone()),
        name: Some(one.name.clone()),
    }
}

fn in_files(page: Page) -> bool {
    matches!(
        page,
        Page::Files | Page::FilesDeleted | Page::FilesSnapshots
    )
}

fn may_see(role: Role, page: Page) -> bool {
    match page {
        Page::Developer => role == Role::Admin && sandboxes::AVAILABLE,
        Page::Devices => true,
        page => role == Role::Admin || in_files(page),
    }
}

fn tidy(role: Role, links: Vec<AssistantLink>) -> Vec<AssistantLink> {
    let mut kept = Vec::new();
    for link in links {
        if kept.len() < MOST && may_see(role, link.page) && !kept.contains(&link) {
            kept.push(link);
        }
    }
    kept
}

fn from_guide(
    role: Role,
    question: &str,
    guide: &str,
    pages: &[Page],
    shares: &Value,
) -> Vec<AssistantLink> {
    let links = pages.iter().flat_map(|page| match in_files(*page) {
        true => folders(*page, question, guide, shares),
        false => vec![only(*page)],
    });
    tidy(role, links.collect())
}

/// The place `page` in the folder that was meant, or Files where the person chooses one.
fn folders(page: Page, question: &str, guide: &str, shares: &Value) -> Vec<AssistantLink> {
    let shares = shares.as_array().map(Vec::as_slice).unwrap_or_default();
    let title = |share: &Value| {
        let shown = share["displayName"]
            .as_str()
            .filter(|name| !name.is_empty());
        shown
            .or(share["name"].as_str())
            .unwrap_or_default()
            .to_owned()
    };
    let open: Vec<_> = shares
        .iter()
        .filter(|share| match page {
            _ if share["unavailable"] == true => false,
            Page::FilesDeleted => share["level"] == "write" && share["readOnly"] != true,
            Page::FilesSnapshots => share["snapshots"] == true,
            _ => true,
        })
        .map(|share| {
            let name = title(share);
            let twin = shares.iter().any(|other| {
                other["name"] != share["name"] && title(other).eq_ignore_ascii_case(&name)
            });
            Named {
                target: share["name"].as_str().unwrap_or_default().to_owned(),
                name: match share["pool"].as_str() {
                    Some(pool) if twin => format!("{name} ({pool})"),
                    _ => name,
                },
            }
        })
        // A folder called like something in the guide could be named by accident.
        .filter(|share| !says(&guide.to_lowercase(), &share.name.to_lowercase()))
        .collect();
    let mut meant = meant(&open, question);
    if meant.is_empty()
        && let ([one], [_]) = (open.as_slice(), shares)
    {
        meant.push(one);
    }
    if meant.is_empty() {
        return vec![only(Page::Files)];
    }
    meant.into_iter().map(|share| to(page, share)).collect()
}

/// Those that `text` names.
fn meant<'a>(known: &'a [Named], text: &str) -> Vec<&'a Named> {
    let text = text.to_lowercase();
    let named = |one: &&Named| {
        says(&text, &one.name.to_lowercase()) || says(&text, &one.target.to_lowercase())
    };
    known.iter().filter(named).collect()
}

fn words(text: &str) -> Vec<&str> {
    text.split(|c: char| !c.is_alphanumeric())
        .filter(|word| !word.is_empty())
        .collect()
}

/// Whether `text` has `name` as whole words.
fn says(text: &str, name: &str) -> bool {
    let wanted = words(name);
    if wanted.is_empty() {
        return false;
    }
    // Not every script puts spaces between words.
    words(text).windows(wanted.len()).any(|part| part == wanted)
        || !name.is_ascii() && text.contains(name)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agents::help;

    #[test]
    fn links_open_only_known_places_the_account_may_see() {
        let shares = json!([
            {"name": "photos", "displayName": "Photos", "pool": "tank", "level": "write", "readOnly": false, "snapshots": true},
            {"name": "films", "pool": "tank", "level": "read", "readOnly": false, "snapshots": false},
            {"name": "files", "pool": "tank", "level": "write", "readOnly": false, "snapshots": true},
        ]);
        let guide = help::guide("restore deleted file").unwrap();
        let pages: Vec<Page> = serde_json::from_value(guide["pages"].clone()).unwrap();
        let text = guide["text"].as_str().unwrap();
        let links = |role, question: &str| -> Vec<(Page, Option<String>)> {
            from_guide(role, question, text, &pages, &shares)
                .into_iter()
                .map(|link| (link.page, link.target))
                .collect()
        };
        let photos = || Some("photos".to_owned());
        assert_eq!(
            links(Role::Admin, "I deleted a file in Photos"),
            [
                (Page::FilesDeleted, photos()),
                (Page::FilesSnapshots, photos()),
                (Page::Backups, None)
            ]
        );
        assert_eq!(
            links(Role::Member, "I deleted a file in Photos"),
            [
                (Page::FilesDeleted, photos()),
                (Page::FilesSnapshots, photos())
            ]
        );
        // One it can't restore to, one that doesn't exist, and a word of the guide.
        for question in ["in films", "in secret", "Where are my deleted files?"] {
            assert_eq!(
                links(Role::Admin, question),
                [(Page::Files, None), (Page::Backups, None)]
            );
        }
    }
}
