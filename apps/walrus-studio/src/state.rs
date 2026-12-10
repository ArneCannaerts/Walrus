//! What the studio itself remembers: where the library looks, and which
//! files were added by hand. The settings file stays the host's business.

use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct StudioState {
    /// Folders whose pictures, videos and scene folders are listed.
    pub folders: Vec<PathBuf>,
    /// Single files and scene folders added without their folder.
    pub files: Vec<PathBuf>,
    /// Interface size, 1.0 = normal. Chosen in Settings.
    pub scale: Option<f32>,
    /// Stronger text and outlines.
    pub high_contrast: bool,
    /// Look for a newer version when the studio starts (at most once a day).
    pub check_updates: bool,
    /// Where the small file describing the latest version is.
    pub update_url: String,
    /// When the last check ran, seconds since 1970.
    pub last_update_check: u64,
}

impl StudioState {
    /// Interface size limits offered in Settings.
    pub const SCALE: std::ops::RangeInclusive<f32> = 0.8..=2.0;

    pub fn ui_scale(&self) -> f32 {
        self.scale.unwrap_or(1.0).clamp(*Self::SCALE.start(), *Self::SCALE.end())
    }

    pub fn load(file: &Path) -> StudioState {
        std::fs::read_to_string(file).ok().and_then(|t| toml::from_str(&t).ok()).unwrap_or_default()
    }

    pub fn save(&self, file: &Path) {
        if let Some(dir) = file.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        let tmp = file.with_extension("tmp");
        if std::fs::write(&tmp, toml::to_string_pretty(self).unwrap_or_default()).is_ok() {
            let _ = std::fs::rename(&tmp, file);
        }
    }

    pub fn add_folder(&mut self, folder: PathBuf) {
        if !self.folders.contains(&folder) {
            self.folders.push(folder);
        }
    }

    pub fn add_file(&mut self, file: PathBuf) {
        if !self.files.contains(&file) {
            self.files.push(file);
        }
    }
}

/// Where the studio keeps and finds things.
#[derive(Clone, Debug)]
pub struct Paths {
    pub settings: PathBuf,
    pub state: PathBuf,
    pub library: PathBuf,
    /// Where crash reports of the host and the studio are written.
    pub crashes: PathBuf,
}

impl Paths {
    pub fn new(settings: Option<PathBuf>) -> Paths {
        let roaming = walrus_platform::shell::roaming_app_data().unwrap_or_else(|_| PathBuf::from(".")).join("Walrus");
        Paths {
            settings: settings.unwrap_or_else(|| roaming.join(walrus_config::FILE_NAME)),
            state: roaming.join("studio.toml"),
            library: roaming.join("library"),
            crashes: walrus_platform::shell::local_app_data().unwrap_or_else(|_| PathBuf::from(".")).join("Walrus").join("crashes"),
        }
    }

    /// Everything inside `dir`, for trying the studio without touching the real settings.
    pub fn in_folder(dir: &Path) -> Paths {
        Paths {
            settings: dir.join(walrus_config::FILE_NAME),
            state: dir.join("studio.toml"),
            library: dir.join("library"),
            crashes: dir.join("crashes"),
        }
    }

    pub fn config_dir(&self) -> &Path {
        self.settings.parent().unwrap_or(Path::new("."))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn state_round_trips_and_ignores_duplicates() {
        let dir = std::env::temp_dir().join(format!("walrus-studio-state-{}", std::process::id()));
        let file = dir.join("studio.toml");
        let mut s = StudioState::default();
        s.add_folder("C:/pics".into());
        s.add_folder("C:/pics".into());
        s.add_file("C:/a.mp4".into());
        s.save(&file);
        assert_eq!(StudioState::load(&file), s);
        assert_eq!(s.folders.len(), 1);
        // A damaged file is not an error: the studio starts with an empty state.
        std::fs::write(&file, "folders = [").unwrap();
        assert_eq!(StudioState::load(&file), StudioState::default());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
