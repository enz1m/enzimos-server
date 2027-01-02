use std::collections::{BTreeMap, BTreeSet};
use std::sync::LazyLock;

use enzimos_server_protocol::AssistantPage;
use serde_json::{Value, json};

#[derive(serde::Deserialize, serde::Serialize)]
struct Section {
    article: String,
    menu: Vec<String>,
    heading: String,
    #[serde(skip_serializing)]
    pages: Vec<AssistantPage>,
    text: String,
    /// The text with its lines, lists and bold names.
    #[serde(skip_serializing)]
    shown: String,
}

struct Indexed {
    section: Section,
    heading: BTreeSet<String>,
    article: BTreeSet<String>,
    body: BTreeSet<String>,
}

static GUIDE: LazyLock<Vec<Indexed>> = LazyLock::new(|| {
    let sections: Vec<Section> =
        serde_json::from_str(include_str!("help.json")).expect("bundled server documentation");
    sections
        .into_iter()
        .map(|section| Indexed {
            heading: words(&section.heading),
            article: words(&section.article),
            body: words(&section.text),
            section,
        })
        .collect()
});

fn words(text: &str) -> BTreeSet<String> {
    let text = text
        .to_ascii_lowercase()
        .replace("bring back", "restore")
        .replace("back up", "backup");
    text.split(|c: char| !c.is_alphanumeric())
        .filter(|s| {
            const COMMON: &str = "an and another are back by can do does for from get go have here how in is it just let look my need of on open or should single start the to want what where which with work you your";
            s.len() > 1 && !COMMON.split_whitespace().any(|word| word == *s)
        })
        .map(|s| {
            match s {
                "macos" | "macbook" | "finder" => "mac",
                "windows" | "explorer" => "window",
                "iphone" | "android" | "mobile" | "smartphone" => "phone",
                "yesterday" | "yesterdays" | "previous" | "older" => "earlier",
                "bin" | "trash" | "removed" | "binned" | "delete" | "deleting" => "deleted",
                "person" | "people" | "users" => "user",
                "create" => "add",
                "bring" | "recover" | "restoring" => "restore",
                "shared" => "share",
                "snapshots" | "version" | "versions" => "snapshot",
                _ if s.len() > 3 && !s.ends_with("ss") => s.strip_suffix('s').unwrap_or(s),
                _ => s,
            }
            .to_owned()
        })
        .collect()
}

// Allow one insertion, deletion, substitution or adjacent transposition.
fn typo(a: &str, b: &str) -> bool {
    if !a.is_ascii() || !b.is_ascii() || a.len().abs_diff(b.len()) > 1 {
        return false;
    }
    let (a, b) = if a.len() >= b.len() { (a, b) } else { (b, a) };
    let i = a.bytes().zip(b.bytes()).take_while(|(x, y)| x == y).count();
    if a.len() > b.len() {
        return a[i + 1..] == b[i..];
    }
    let (a, b) = (&a.as_bytes()[i..], &b.as_bytes()[i..]);
    !a.is_empty()
        && (a[1..] == b[1..] || (a.len() >= 2 && a[0] == b[1] && a[1] == b[0] && a[2..] == b[2..]))
}

fn query_words(query: &str) -> BTreeSet<String> {
    static VOCABULARY: LazyLock<BTreeSet<&str>> = LazyLock::new(|| {
        GUIDE
            .iter()
            .flat_map(|entry| {
                entry
                    .heading
                    .iter()
                    .chain(&entry.body)
                    .chain(&entry.article)
            })
            .map(String::as_str)
            .collect()
    });
    words(&query.chars().take(256).collect::<String>())
        .into_iter()
        .map(|word| {
            if word.len() >= 5 && !VOCABULARY.contains(word.as_str()) {
                let mut candidates = VOCABULARY.iter().filter(|other| typo(&word, other));
                if let Some(&only) = candidates.next()
                    && candidates.next().is_none()
                {
                    return only.to_owned();
                }
            }
            word
        })
        .collect()
}

fn specific(word: &str) -> bool {
    const GENERIC: &str = "add change check create file folder make one set up";
    !GENERIC.split_whitespace().any(|term| term == word)
}

/// The sections that fit, best first. The words in `newest` count twice.
fn rank(terms: &BTreeSet<String>, newest: &BTreeSet<String>) -> Vec<(usize, &'static Indexed)> {
    let mut weights = BTreeMap::new();
    for word in terms {
        let frequency = GUIDE
            .iter()
            .filter(|s| {
                s.heading.contains(word) || s.article.contains(word) || s.body.contains(word)
            })
            .count();
        let weight = 1 + (GUIDE.len() / (frequency + 1)).max(1).ilog2() as usize;
        weights.insert(word, weight * (1 + usize::from(newest.contains(word))));
    }
    let mut ranked = Vec::new();
    for entry in GUIDE.iter() {
        // A shared action or object alone can point at an unrelated procedure.
        let relevant = terms.iter().any(|word| {
            specific(word)
                && (entry.heading.contains(word)
                    || (entry.body.contains(word)
                        && weights[word] >= 4
                        && entry.body.intersection(terms).count() >= 2))
        });
        if !relevant {
            continue;
        }
        let score: usize = weights
            .iter()
            .map(|(&word, weight)| {
                weight
                    * (6 * usize::from(entry.heading.contains(word))
                        + usize::from(entry.article.contains(word))
                        + 2 * usize::from(entry.body.contains(word)))
            })
            .sum();
        let complete = !entry.heading.is_empty() && entry.heading.is_subset(terms);
        if score > 0 {
            ranked.push((score + 8 * usize::from(complete), entry));
        }
    }
    ranked.sort_by_key(|(score, entry)| (std::cmp::Reverse(*score), entry.heading.len()));
    ranked
}

fn live(terms: &BTreeSet<String>) -> bool {
    const LIVE: &str = "currently now last did today running stopped status missed";
    LIVE.split_whitespace().any(|word| terms.contains(word))
}

fn names(entry: &Indexed, terms: &BTreeSet<String>) -> bool {
    entry.heading.intersection(terms).any(|word| specific(word))
}

fn volunteered(query: &str) -> Option<&'static Section> {
    scored(query).map(|(_, section)| section)
}

fn scored(query: &str) -> Option<(usize, &'static Section)> {
    let terms = query_words(query);
    let (score, best) = rank(&terms, &BTreeSet::new()).into_iter().next()?;
    // An incidental mention in the body is not enough to volunteer advice.
    let how = query
        .split_whitespace()
        .any(|word| word.eq_ignore_ascii_case("how"));
    // The model searches for the title itself. "Which folders are shared" has the same words.
    let count = |text: &str| text.split_whitespace().count();
    let title = best.heading == terms && count(query) <= count(&best.section.heading);
    let named = title || how && !best.heading.is_empty() && best.heading.is_subset(&terms);
    let minimum = match live(&terms) {
        true => 60,
        // Short titles are made of common words, which count little.
        false if named => 30,
        false => 36,
    };
    (score >= minimum && names(best, &terms)).then_some((score, &best.section))
}

/// Such as "and on a Mac?" after the section `title` answered the question `before`.
fn continued(title: &str, before: &str, question: &str) -> Option<&'static Section> {
    const POINTING: &str = "about again if instead one that them then there these this those";
    let mut newest = query_words(question);
    newest.retain(|word| !POINTING.split_whitespace().any(|other| other == word));
    if live(&newest) {
        return None;
    }
    let mut terms = query_words(&format!("{title} {before}"));
    terms.extend(newest.iter().cloned());
    let (score, best) = rank(&terms, &newest)
        .into_iter()
        .find(|(_, entry)| newest.is_empty() || names(entry, &newest))?;
    // Its title is what the model is told to search for.
    (score >= 36 && volunteered(&best.section.heading).is_some()).then_some(&best.section)
}

pub(super) fn guide(query: &str) -> Option<Value> {
    volunteered(query).map(entry)
}

const END: [char; 6] = ['?', '.', '!', '？', '。', '؟'];

pub(super) fn parts(message: &str) -> Vec<&str> {
    message
        .split(END)
        .flat_map(|sentence| sentence.split([',', ';', '，', '、']))
        .flat_map(|part| part.split(" and "))
        .map(str::trim)
        .filter(|part| !query_words(part).is_empty())
        .collect()
}

/// Which of the parts the section `title` answers.
fn answered(parts: &[&str], title: &str) -> Option<usize> {
    let score = |part: &str| {
        let ranked = rank(&query_words(part), &BTreeSet::new());
        let own = |entry: &Indexed| {
            let Section {
                heading, article, ..
            } = &entry.section;
            heading == title || heading.is_empty() && article == title
        };
        ranked.into_iter().find(|(_, entry)| own(entry))
    };
    let scored = parts.iter().enumerate();
    let best = scored
        .filter_map(|(at, part)| Some((score(part)?.0, at)))
        .max();
    best.map(|(_, at)| at)
}

/// The part of a message that the section `title` answers.
pub(super) fn part<'a>(message: &'a str, title: &str) -> &'a str {
    let parts = parts(message);
    answered(&parts, title).map_or(message, |at| parts[at])
}

/// What a message asks besides the sections `titles`. In a language that the guide doesn't
/// know, that is the whole message.
pub(super) fn rest(message: &str, titles: &[impl AsRef<str>]) -> Option<String> {
    let mut open = parts(message);
    for title in titles {
        if open.len() < 2 {
            return None;
        }
        let Some(at) = answered(&open, title.as_ref()) else {
            return Some(message.to_owned());
        };
        open.remove(at);
    }
    (!open.is_empty()).then(|| open.join(", "))
}

/// The section for a message, or for a part of it that asks for one on its own.
pub(super) fn offered(message: &str) -> Option<Value> {
    let within = |part: &str| {
        let (score, own) = scored(part)?;
        // One shared word says little about a long title.
        let title = words(&own.heading);
        if title.intersection(&query_words(part)).count() * 2 < title.len() {
            return None;
        }
        // The rest of the message says what such a word stands for.
        let points = part.split(' ').any(|word| matches!(word, "it" | "one"));
        let whole = continued("", message, part).filter(|_| points);
        Some((score, whole.unwrap_or(own)))
    };
    let best = parts(message).into_iter().filter_map(within);
    let best = best.max_by_key(|(score, _)| *score);
    let best = best.map(|(_, section)| entry(section));
    // Sentences explain each other. Two requests in one sentence mix up their words.
    if message.trim_end_matches(END).contains(END) {
        guide(message).or(best)
    } else {
        best.or_else(|| guide(message))
    }
}

/// The section for a question that follows on from one.
pub(super) fn next_guide(title: &str, before: &str, question: &str) -> Option<Value> {
    volunteered(question)
        .or_else(|| continued(title, before, question))
        .map(entry)
}

fn entry(section: &Section) -> Value {
    let title = if section.heading.is_empty() {
        &section.article
    } else {
        &section.heading
    };
    json!({
        "section": format!("{}#{}", section.article, section.heading),
        "title": title,
        "text": section.shown,
        "pages": section.pages,
    })
}

fn find(query: &str) -> Vec<&'static Section> {
    let terms = query_words(query);
    let ranked = rank(&terms, &BTreeSet::new());
    let mut sections = Vec::new();
    if let Some((best, first)) = ranked.first() {
        sections.push(&first.section);
        if let Some((_, other)) = ranked.iter().skip(1).find(|(score, other)| {
            score * 2 >= *best
                && other
                    .heading
                    .intersection(&terms)
                    .any(|word| !first.heading.contains(word) && !first.body.contains(word))
        }) {
            sections.push(&other.section);
        }
    }
    sections
}

pub(super) fn search(query: &str) -> Value {
    json!({
        "instructions": "Answer with the exact sentences from text in the user’s language. Do not add steps or passwords. If the text does not answer, say the guide does not say.",
        "sections": find(query),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn app_logs_and_network_access_point_to_the_dashboard() {
        let entry = offered("Where can I check an app's logs and network access?").unwrap();
        assert_eq!(entry["pages"][0], "apps");
        let text = entry["text"].as_str().unwrap();
        assert!(text.contains("**Logs**") && text.contains("**App access**"));
    }

    #[test]
    fn choosing_app_storage_points_to_the_store() {
        let entry = offered("Where do I choose which pool holds an app and its data?").unwrap();
        assert_eq!(entry["pages"][0], "appStore");
        for query in [
            "pool selector setting up an app",
            "where does an app save its files",
        ] {
            assert_eq!(guide(query).unwrap()["title"], entry["title"]);
        }
        assert!(entry["text"].as_str().unwrap().contains("**Install**"));
        assert!(
            entry["text"]
                .as_str()
                .unwrap()
                .contains("**Pool for its data**")
        );
    }

    #[test]
    fn deleted_files_and_connections_have_distinct_instructions() {
        let result = search("restore deleted file");
        assert!(
            result["sections"][0]["text"]
                .as_str()
                .unwrap()
                .contains("Recently deleted")
        );
        let mac = search("connect Mac Finder");
        assert!(
            mac["sections"][0]["text"]
                .as_str()
                .unwrap()
                .contains("smb://")
        );
        assert_eq!(search("create folder for homework")["sections"], json!([]));
        assert_eq!(search("create folder")["sections"], json!([]));
        assert!(guide("Which apps are up right now and which are down?").is_none());
        assert!(
            guide("Where do I set the share passwrd?").unwrap()["text"]
                .as_str()
                .unwrap()
                .contains("Users")
        );
        assert!(
            guide("check for server udpates").unwrap()["text"]
                .as_str()
                .unwrap()
                .contains("Check now")
        );
        let phone = "Open shared folders on a phone";
        let follow = |question| next_guide(phone, "How do I see a share on my phone?", question);
        assert_eq!(
            follow("And from a Mac?").unwrap()["title"],
            "Connect a Mac to a shared folder"
        );
        assert_eq!(follow("Where is that?").unwrap()["title"], phone);
        assert!(follow("ok, thank you!").is_none());
        assert_eq!(
            offered("Which apps are stopped, and how do I install one?").unwrap()["title"],
            "Install an app"
        );
        assert_eq!(
            offered("How do I update the server and which apps are stopped?").unwrap()["title"],
            "Update"
        );
        assert_eq!(
            offered("My son forgot his share password. Where do I set one?").unwrap()["title"],
            "Set a share password"
        );
        assert_eq!(
            offered("How do I share a folder with my sister?").unwrap()["title"],
            "Share a folder"
        );
        assert!(guide("share folder").is_some());
        assert!(offered("Is there a shared folder called holidays?").is_none());
        assert!(offered("Which shared folders do I have?").is_none());
        let add = "Add a user account";
        assert_eq!(
            offered("Can I create an account for a guest?").unwrap()["title"],
            add
        );
        let both = "How full is my pool, and how do I add a user?";
        assert_eq!(rest(both, &[add]).unwrap(), "How full is my pool");
        assert_eq!(rest("How do I add a user?", &[add]), None);
        assert!(offered("Did the last backup skip anything and if so what?").is_none());
        assert_eq!(search("unlistedtopic")["sections"], json!([]));
    }
}
