//! What the installer says, from the same Fluent catalogues as its web pages.
//! They hold only plain `key = text with { $name }` messages.

use std::collections::HashMap;
use std::sync::LazyLock;

use serde::Serialize;

/// The languages, with their own names, and their catalogues. English first.
pub const LANGUAGES: [(&str, &str, &str); 7] = [
    (
        "en",
        "English",
        include_str!("../../../web/src/installer/i18n/en.ftl"),
    ),
    (
        "bn",
        "বাংলা",
        include_str!("../../../web/src/installer/i18n/bn.ftl"),
    ),
    (
        "hi",
        "हिन्दी",
        include_str!("../../../web/src/installer/i18n/hi.ftl"),
    ),
    (
        "id",
        "Bahasa Indonesia",
        include_str!("../../../web/src/installer/i18n/id.ftl"),
    ),
    (
        "ja",
        "日本語",
        include_str!("../../../web/src/installer/i18n/ja.ftl"),
    ),
    (
        "ru",
        "Русский",
        include_str!("../../../web/src/installer/i18n/ru.ftl"),
    ),
    (
        "zh-Hans",
        "简体中文",
        include_str!("../../../web/src/installer/i18n/zh-Hans.ftl"),
    ),
];

type Catalogue = HashMap<&'static str, &'static str>;

static CATALOGUES: LazyLock<Vec<(&'static str, Catalogue)>> = LazyLock::new(|| {
    LANGUAGES
        .iter()
        .map(|(tag, _, text)| (*tag, parse(text)))
        .collect()
});

fn parse(text: &'static str) -> Catalogue {
    text.lines()
        .filter(|line| line.starts_with(|c: char| c.is_ascii_lowercase()))
        .filter_map(|line| line.split_once(" = "))
        .collect()
}

/// A message by its key, for a person in any language.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Text {
    pub key: &'static str,
    pub args: Vec<(&'static str, String)>,
}

impl Text {
    pub fn new(key: &'static str) -> Self {
        Self { key, args: vec![] }
    }

    pub fn with(mut self, name: &'static str, value: &str) -> Self {
        self.args.push((name, value.to_owned()));
        self
    }

    pub fn arg(&self, name: &str) -> &str {
        self.args
            .iter()
            .find(|(n, _)| *n == name)
            .map_or("", |(_, value)| value)
    }

    /// In `language`, or English where it has no such message.
    pub fn say(&self, language: &str) -> String {
        let find = |tag: &str| {
            let (_, catalogue) = CATALOGUES.iter().find(|(t, _)| *t == tag)?;
            catalogue.get(self.key).copied()
        };
        let text = find(language).or_else(|| find("en")).unwrap_or(self.key);
        self.args
            .iter()
            .fold(text.to_owned(), |text, (name, value)| {
                text.replace(&format!("{{ ${name} }}"), value)
            })
    }

    pub fn english(&self) -> String {
        self.say("en")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_language_says_everything() {
        let holes = |text: &str| {
            let mut names: Vec<String> = text
                .split("{ $")
                .skip(1)
                .filter_map(|rest| rest.split_once(" }").map(|(name, _)| name.to_owned()))
                .collect();
            names.sort();
            names
        };
        let (_, english) = &CATALOGUES[0];
        for (tag, catalogue) in CATALOGUES.iter() {
            assert_eq!(catalogue.len(), english.len(), "{tag}");
            for (key, text) in english {
                assert_eq!(holes(catalogue[key]), holes(text), "{tag} {key}");
            }
        }
    }
}
