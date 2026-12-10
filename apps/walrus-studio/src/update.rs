//! Looking for a newer Walrus. Off until the user gives an address and turns
//! it on: nothing is requested from the network otherwise. A check downloads
//! one small JSON file and compares version numbers; nothing is ever
//! downloaded or installed by itself, the user follows the link.
//!
//! The file looks like
//! `{ "version": "0.2.0", "page": "https://example.org/walrus", "notes": "What is new." }`.

use serde::Deserialize;
use std::time::Duration;

/// A release that is newer than the running program.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Found {
    pub version: String,
    /// Where to read about it and download it.
    pub page: String,
    pub notes: String,
}

#[derive(Deserialize)]
struct Manifest {
    version: String,
    page: String,
    #[serde(default)]
    notes: String,
}

/// `1.2.3` (or `1.2`, `v1.2.3-beta`) as numbers; `None` if it does not start with digits.
pub fn parse_version(text: &str) -> Option<[u64; 3]> {
    let core = text.trim().trim_start_matches('v').split(['-', '+']).next()?;
    let mut out = [0u64; 3];
    let mut parts = core.split('.');
    for slot in &mut out {
        match parts.next() {
            Some(p) => *slot = p.parse().ok()?,
            None => break,
        }
    }
    if parts.next().is_some() {
        return None;
    }
    Some(out)
}

/// Reads a manifest and returns the release if it is newer than `current`.
pub fn newer_than(current: &str, manifest: &[u8]) -> Result<Option<Found>, String> {
    let m: Manifest = serde_json::from_slice(manifest).map_err(|e| format!("the update information is not valid: {e}"))?;
    let theirs = parse_version(&m.version).ok_or_else(|| format!("{:?} is not a version number", m.version))?;
    let ours = parse_version(current).ok_or_else(|| format!("{current:?} is not a version number"))?;
    // The page is opened by the user's click, so it must be a plain web address.
    if !m.page.starts_with("https://") {
        return Err("the update page is not an https address".to_owned());
    }
    Ok((theirs > ours).then(|| Found { version: m.version, page: m.page, notes: m.notes.chars().take(500).collect() }))
}

/// Fetches the manifest at `url` and compares it with this program's version.
pub fn check(url: &str) -> Result<Option<Found>, String> {
    let body =
        walrus_platform::http::get(url, Duration::from_secs(10), 64 * 1024).map_err(|e| format!("could not look for updates: {e}"))?;
    newer_than(env!("CARGO_PKG_VERSION"), &body)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn versions_compare_as_numbers_not_text() {
        assert_eq!(parse_version("1.2.3"), Some([1, 2, 3]));
        assert_eq!(parse_version("v0.10"), Some([0, 10, 0]));
        assert_eq!(parse_version("2.0.0-beta.1"), Some([2, 0, 0]));
        assert_eq!(parse_version("1.2.3.4"), None);
        assert_eq!(parse_version("latest"), None);
        assert!(parse_version("0.10.0") > parse_version("0.9.0"));
    }

    #[test]
    fn only_a_newer_release_is_reported() {
        let json = |v: &str| format!(r#"{{"version":"{v}","page":"https://example.org/walrus","notes":"Fixes."}}"#);
        let found = newer_than("0.1.0", json("0.2.0").as_bytes()).unwrap().unwrap();
        assert_eq!((found.version.as_str(), found.notes.as_str()), ("0.2.0", "Fixes."));
        assert_eq!(newer_than("0.2.0", json("0.2.0").as_bytes()).unwrap(), None);
        assert_eq!(newer_than("0.3.0", json("0.2.0").as_bytes()).unwrap(), None, "never offers a downgrade");
    }

    #[test]
    fn a_bad_or_hostile_manifest_is_an_error_not_a_link() {
        assert!(newer_than("0.1.0", b"not json").is_err());
        assert!(newer_than("0.1.0", br#"{"version":"x","page":"https://a.b"}"#).is_err());
        assert!(newer_than("0.1.0", br#"{"version":"9.0.0","page":"file:///C:/Windows/System32/calc.exe"}"#).is_err());
        assert!(newer_than("0.1.0", br#"{"version":"9.0.0","page":"javascript:alert(1)"}"#).is_err());
        let long = format!(r#"{{"version":"9.0.0","page":"https://a.b","notes":"{}"}}"#, "x".repeat(5000));
        assert_eq!(newer_than("0.1.0", long.as_bytes()).unwrap().unwrap().notes.len(), 500);
    }
}
