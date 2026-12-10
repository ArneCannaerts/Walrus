//! Translations.
//!
//! The English text in the code is the key: `t("Settings")` returns the
//! translation of "Settings" in the current language, or "Settings" itself if
//! there is none. A screen translated only in part therefore works, and the
//! code stays readable. Catalogues are TOML files in `locales/`, compiled in.
//!
//! Dates and month names are not here: Windows already knows them for the
//! user's language (see `walrus_platform::locale`).

use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::fmt::Display;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicU8, Ordering};

/// What the settings file says.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Language {
    /// Follow Windows.
    #[default]
    Auto,
    English,
    Dutch,
}

impl Language {
    pub const ALL: [Language; 3] = [Language::Auto, Language::English, Language::Dutch];

    /// How the language is named in its own words (so it can be found whatever the current one is).
    pub fn own_name(self) -> &'static str {
        match self {
            Language::Auto => "Windows",
            Language::English => "English",
            Language::Dutch => "Nederlands",
        }
    }

    /// The language to use, given Windows' locale tag (`nl-BE`, `en-US`, …).
    pub fn resolve(self, windows_tag: Option<&str>) -> Lang {
        match self {
            Language::English => Lang::En,
            Language::Dutch => Lang::Nl,
            Language::Auto => match windows_tag.map(|t| t.to_ascii_lowercase()) {
                Some(t) if t == "nl" || t.starts_with("nl-") => Lang::Nl,
                _ => Lang::En,
            },
        }
    }
}

/// A language that has a catalogue.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Lang {
    En,
    Nl,
}

impl Lang {
    /// The language's name in its own words.
    pub fn name(self) -> &'static str {
        match self {
            Lang::En => "English",
            Lang::Nl => "Nederlands",
        }
    }
}

static CURRENT: AtomicU8 = AtomicU8::new(0);

/// Chooses the language `t` translates into.
pub fn set(lang: Lang) {
    CURRENT.store(lang as u8, Ordering::Relaxed);
}

pub fn current() -> Lang {
    if CURRENT.load(Ordering::Relaxed) == Lang::Nl as u8 { Lang::Nl } else { Lang::En }
}

const NL: &str = include_str!("../locales/nl.toml");

fn catalogue(lang: Lang) -> Option<&'static HashMap<String, String>> {
    static NL_MAP: OnceLock<HashMap<String, String>> = OnceLock::new();
    match lang {
        Lang::En => None,
        Lang::Nl => Some(NL_MAP.get_or_init(|| parse(NL).expect("locales/nl.toml is valid (checked by a test)"))),
    }
}

/// Reads a catalogue: a flat TOML table of `"English" = "Translation"`.
pub fn parse(text: &str) -> Result<HashMap<String, String>, String> {
    toml::from_str(text).map_err(|e| e.to_string())
}

/// The translation of `english` in `lang`, or `english`.
pub fn translate(lang: Lang, english: &'static str) -> &'static str {
    catalogue(lang).and_then(|c| c.get(english)).map(String::as_str).unwrap_or(english)
}

/// The translation in the current language.
pub fn t(english: &'static str) -> &'static str {
    translate(current(), english)
}

/// Translates, then fills each `{}` with the next argument.
pub fn tf(english: &'static str, args: &[&dyn Display]) -> String {
    fill(t(english), args)
}

/// Fills each `{}` of `text` with the next argument. `{{` and `}}` are braces.
pub fn fill(text: &str, args: &[&dyn Display]) -> String {
    let mut out = String::with_capacity(text.len() + 16);
    let mut next = args.iter();
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        match (c, chars.peek()) {
            ('{', Some('{')) => {
                chars.next();
                out.push('{');
            }
            ('}', Some('}')) => {
                chars.next();
                out.push('}');
            }
            ('{', Some('}')) => {
                chars.next();
                if let Some(a) = next.next() {
                    out.push_str(&a.to_string());
                }
            }
            _ => out.push(c),
        }
    }
    out
}

/// The keys of the Dutch catalogue, for the tests that check them against the code.
pub fn dutch_keys() -> Vec<String> {
    catalogue(Lang::Nl).map(|c| c.keys().cloned().collect()).unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn auto_follows_windows_and_an_explicit_choice_wins() {
        assert_eq!(Language::Auto.resolve(Some("nl-BE")), Lang::Nl);
        assert_eq!(Language::Auto.resolve(Some("NL")), Lang::Nl);
        assert_eq!(Language::Auto.resolve(Some("en-US")), Lang::En);
        assert_eq!(Language::Auto.resolve(Some("nlx-FOO")), Lang::En, "only the language nl, not any prefix");
        assert_eq!(Language::Auto.resolve(None), Lang::En);
        assert_eq!(Language::Dutch.resolve(Some("en-US")), Lang::Nl);
        assert_eq!(Language::English.resolve(Some("nl-NL")), Lang::En);
    }

    #[test]
    fn untranslated_text_is_shown_as_written() {
        assert_eq!(translate(Lang::Nl, "A sentence nobody translated"), "A sentence nobody translated");
        assert_eq!(translate(Lang::En, "Settings"), "Settings");
        assert_eq!(translate(Lang::Nl, "Settings"), "Instellingen");
    }

    #[test]
    fn placeholders_are_filled_in_order() {
        assert_eq!(fill("{} of {}", &[&3, &"five"]), "3 of five");
        assert_eq!(fill("{{literal}} {}", &[&1]), "{literal} 1");
        assert_eq!(fill("no holes", &[&1]), "no holes");
        assert_eq!(fill("{} {}", &[&1]), "1 ", "a missing argument leaves nothing rather than panicking");
    }

    #[test]
    fn the_dutch_catalogue_is_valid_and_keeps_every_placeholder() {
        let map = parse(NL).expect("valid TOML");
        assert!(map.len() > 20);
        for (english, dutch) in &map {
            let holes = |s: &str| s.matches("{}").count();
            assert_eq!(holes(english), holes(dutch), "placeholders differ in {english:?}");
            assert!(!dutch.trim().is_empty(), "{english:?} has an empty translation");
            assert_ne!(english, dutch, "{english:?} is 'translated' to itself");
        }
    }

    #[test]
    fn the_language_setting_round_trips_through_toml() {
        #[derive(Serialize, Deserialize, PartialEq, Debug)]
        struct T {
            language: Language,
        }
        for l in Language::ALL {
            let text = toml::to_string(&T { language: l }).unwrap();
            assert_eq!(toml::from_str::<T>(&text).unwrap(), T { language: l });
        }
        assert!(toml::from_str::<T>("language = \"klingon\"").is_err());
    }
}
