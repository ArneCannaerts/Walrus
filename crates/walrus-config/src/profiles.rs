//! Profiles: whole settings files kept in `profiles\` next to the settings
//! file. One whose `[profile] monitors` list names exactly the monitors that
//! are connected takes the place of the settings file while they are (a
//! laptop on its dock shows other wallpapers than on its own).

use crate::{Config, ConfigError, ProfileInfo};
use std::path::{Path, PathBuf};
use walrus_core::MonitorInfo;

/// One profile file.
#[derive(Clone, Debug, PartialEq)]
pub struct Profile {
    pub file: PathBuf,
    /// The profile's own name, or its file name.
    pub name: String,
    pub config: Config,
}

impl Profile {
    /// The monitors that switch to this profile by themselves.
    pub fn monitors(&self) -> &[String] {
        self.config.profile.as_ref().map_or(&[], |p| &p.monitors)
    }
}

/// Where the profiles of `settings_file` are kept.
pub fn dir_of(settings_file: &Path) -> PathBuf {
    settings_file.parent().unwrap_or(Path::new(".")).join("profiles")
}

/// Every valid profile in `dir`, by name. Files that do not parse are skipped
/// (and logged), so one broken file does not hide the others.
pub fn list(dir: &Path) -> Vec<Profile> {
    let Ok(entries) = std::fs::read_dir(dir) else { return Vec::new() };
    let mut profiles: Vec<Profile> = entries
        .filter_map(Result::ok)
        .map(|e| e.path())
        .filter(|p| p.extension().is_some_and(|e| e.eq_ignore_ascii_case("toml")))
        .filter_map(|file| match Config::load(&file) {
            Ok(config) => {
                let stem = file.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
                let name = config.profile.as_ref().map(|p| p.name.clone()).filter(|n| !n.is_empty()).unwrap_or(stem);
                Some(Profile { file, name, config })
            }
            Err(e) => {
                tracing::warn!("skipping profile: {e}");
                None
            }
        })
        .collect();
    profiles.sort_by_key(|p| p.name.to_lowercase());
    profiles
}

/// The profile for exactly the monitors in `connected`, if one is set up for
/// them.
pub fn matching<'a>(profiles: &'a [Profile], connected: &[MonitorInfo]) -> Option<&'a Profile> {
    let mut keys: Vec<String> = connected.iter().map(|m| m.id.short_key()).collect();
    keys.sort();
    profiles.iter().find(|p| {
        let mut wanted: Vec<String> = p.monitors().to_vec();
        wanted.sort();
        !wanted.is_empty() && wanted == keys
    })
}

/// A file name for `name`: letters, digits, spaces, dashes and underscores.
pub fn file_name(name: &str) -> String {
    let cleaned: String = name.trim().chars().map(|c| if c.is_alphanumeric() || matches!(c, ' ' | '-' | '_') { c } else { '_' }).collect();
    format!("{}.toml", cleaned.trim())
}

/// Saves a copy of `config` as profile `name` in `dir`, set to switch in
/// when `monitors` (the connected monitors) are connected, if asked.
pub fn save(dir: &Path, name: &str, config: &Config, monitors: Option<&[MonitorInfo]>) -> Result<PathBuf, ConfigError> {
    if name.trim().is_empty() {
        return Err(ConfigError::Parse { path: dir.to_owned(), message: "a profile needs a name".into() });
    }
    let mut copy = config.clone();
    copy.profile = Some(ProfileInfo {
        name: name.trim().to_owned(),
        monitors: monitors.map(|ms| ms.iter().map(|m| m.id.short_key()).collect()).unwrap_or_default(),
    });
    let file = dir.join(file_name(name));
    copy.save(&file)?;
    Ok(file)
}

/// Makes `profile` the settings file: its settings without the `[profile]`
/// table, saved over `settings_file`.
pub fn apply(profile: &Profile, settings_file: &Path) -> Result<(), ConfigError> {
    let mut config = Config::load_for_editing(&profile.file)?;
    config.profile = None;
    config.save(settings_file)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::edit::{Source, Target};
    use walrus_core::{MonitorId, RectI, Rotation};

    fn monitor(manufacturer: &str, product: u16, connector: u32) -> MonitorInfo {
        MonitorInfo {
            id: MonitorId { manufacturer: manufacturer.into(), product, connector, device_path: String::new() },
            name: manufacturer.into(),
            gdi_name: String::new(),
            desktop_rect: RectI { x: 0, y: 0, width: 100, height: 100 },
            work_rect: RectI { x: 0, y: 0, width: 100, height: 100 },
            dpi: 96,
            refresh_hz: 60.0,
            rotation: Rotation::Identity,
            physical_mm: None,
            primary: false,
        }
    }

    #[test]
    fn a_profile_is_chosen_only_for_exactly_its_monitors() {
        let dir = std::env::temp_dir().join(format!("walrus-profiles-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let (a, b, c) = (monitor("DEL", 1, 0), monitor("IVM", 2, 0), monitor("LG", 3, 0));
        let mut desk = Config::default();
        desk.set_source(&Target::Everywhere, Some(Source::Image("/p/desk.png".into()))).unwrap();
        save(&dir, "Docked", &desk, Some(&[a.clone(), b.clone()])).unwrap();
        save(&dir, "By hand", &Config::default(), None).unwrap();
        std::fs::write(dir.join("broken.toml"), "this is = not valid [").unwrap();

        let all = list(&dir);
        assert_eq!(all.iter().map(|p| p.name.as_str()).collect::<Vec<_>>(), vec!["By hand", "Docked"], "broken files are skipped");
        // Order of the monitors does not matter; a different set does not match.
        assert_eq!(matching(&all, &[b.clone(), a.clone()]).map(|p| p.name.as_str()), Some("Docked"));
        assert!(matching(&all, std::slice::from_ref(&a)).is_none());
        assert!(matching(&all, &[a.clone(), b.clone(), c]).is_none());
        // A profile without monitors is never chosen by itself.
        assert!(matching(&all[..1], &[]).is_none());

        // Applying makes the settings file the profile's settings, without the profile table.
        let settings = dir.join("settings.toml");
        apply(&all[1], &settings).unwrap();
        let applied = Config::load_for_editing(&settings).unwrap();
        assert!(applied.profile.is_none());
        assert_eq!(applied.wallpaper, desk.wallpaper);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn names_become_safe_file_names() {
        assert_eq!(file_name("Docked at work"), "Docked at work.toml");
        assert_eq!(file_name(r"a/b\c:d"), "a_b_c_d.toml");
    }
}
