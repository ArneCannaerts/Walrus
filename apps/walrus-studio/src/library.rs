//! The wallpapers the studio can offer: pictures, videos and scene folders
//! found in the library folders, plus files added one by one.

use crate::state::StudioState;
use std::path::{Path, PathBuf};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Kind {
    Image,
    Video,
    Scene,
}

impl Kind {
    pub fn label(self) -> &'static str {
        match self {
            Kind::Image => "Picture",
            Kind::Video => "Video",
            Kind::Scene => "Scene",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Item {
    /// The file, or for a scene the folder holding `scene.json`.
    pub path: PathBuf,
    pub kind: Kind,
    pub name: String,
}

const IMAGES: &[&str] = &["png", "jpg", "jpeg", "webp", "gif", "bmp"];
const VIDEOS: &[&str] = &["mp4", "m4v", "mov", "mkv", "webm", "avi", "wmv"];

/// What `path` is, if it can be a wallpaper.
pub fn classify(path: &Path) -> Option<Kind> {
    if path.is_dir() {
        return path.join("scene.json").is_file().then_some(Kind::Scene);
    }
    let ext = path.extension()?.to_str()?.to_ascii_lowercase();
    if IMAGES.contains(&ext.as_str()) {
        Some(Kind::Image)
    } else if VIDEOS.contains(&ext.as_str()) {
        Some(Kind::Video)
    } else if path.file_name().is_some_and(|n| n.eq_ignore_ascii_case("scene.json")) {
        // A scene.json picked directly stands for its folder.
        Some(Kind::Scene)
    } else {
        None
    }
}

fn item(path: &Path) -> Option<Item> {
    let kind = classify(path)?;
    let path = if kind == Kind::Scene && path.is_file() { path.parent()?.to_owned() } else { path.to_owned() };
    let name = if kind == Kind::Scene {
        path.file_name()?.to_string_lossy().into_owned()
    } else {
        path.file_stem()?.to_string_lossy().into_owned()
    };
    Some(Item { path, kind, name })
}

/// Everything the library offers, sorted by name. Folders are read one level
/// deep, which is where people keep wallpapers; nothing is read recursively,
/// so pointing the library at a drive does not hang the window.
pub fn scan(state: &StudioState, default_folder: &Path) -> Vec<Item> {
    let mut found: Vec<Item> = Vec::new();
    let mut add = |i: Item| {
        if !found.iter().any(|f| f.path == i.path) {
            found.push(i);
        }
    };
    for folder in std::iter::once(default_folder).chain(state.folders.iter().map(PathBuf::as_path)) {
        let Ok(entries) = std::fs::read_dir(folder) else { continue };
        for entry in entries.filter_map(Result::ok) {
            if let Some(i) = item(&entry.path()) {
                add(i);
            }
        }
    }
    for file in &state.files {
        if let Some(i) = item(file) {
            add(i);
        }
    }
    found.sort_by_key(|i| i.name.to_lowercase());
    found
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_pictures_videos_and_scene_folders_one_level_deep() {
        let root = std::env::temp_dir().join(format!("walrus-studio-library-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let (lib, other) = (root.join("lib"), root.join("other"));
        std::fs::create_dir_all(lib.join("clock")).unwrap();
        std::fs::create_dir_all(lib.join("empty")).unwrap();
        std::fs::create_dir_all(lib.join("deep/nested")).unwrap();
        std::fs::create_dir_all(&other).unwrap();
        std::fs::write(lib.join("clock/scene.json"), "{}").unwrap();
        std::fs::write(lib.join("Sky.PNG"), "x").unwrap();
        std::fs::write(lib.join("notes.txt"), "x").unwrap();
        std::fs::write(lib.join("deep/nested/scene.json"), "{}").unwrap();
        std::fs::write(other.join("loop.mp4"), "x").unwrap();
        std::fs::write(other.join("single.jpg"), "x").unwrap();

        let mut state = StudioState::default();
        state.add_folder(other.clone());
        state.add_file(other.join("single.jpg")); // already listed through its folder
        state.add_file(lib.join("clock/scene.json")); // a scene.json stands for its folder
        let items = scan(&state, &lib);
        let names: Vec<(&str, Kind)> = items.iter().map(|i| (i.name.as_str(), i.kind)).collect();
        assert_eq!(names, vec![("clock", Kind::Scene), ("loop", Kind::Video), ("single", Kind::Image), ("Sky", Kind::Image)]);
        assert_eq!(items[0].path, lib.join("clock"));
        let _ = std::fs::remove_dir_all(&root);
    }
}
