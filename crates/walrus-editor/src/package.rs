//! `.walrus` packages: a scene folder as one file to share.
//!
//! A package is a zip with `scene.json`, the assets the scene uses under
//! `assets/`, and a small `manifest.json`. Importing treats the file as
//! untrusted: names that leave the folder, links, unexpected files, too many
//! or too large entries, and scenes that do not validate are all refused,
//! and nothing is left behind when an import fails.

use std::fs::File;
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use walrus_scene::SceneDocument;
use zip::write::SimpleFileOptions;
use zip::{CompressionMethod, ZipArchive, ZipWriter};

/// The version of the package layout.
pub const PACKAGE_VERSION: u32 = 1;

/// What an import will accept.
#[derive(Clone, Copy, Debug)]
pub struct Limits {
    pub max_entries: usize,
    /// Total size after unpacking.
    pub max_bytes: u64,
}

impl Default for Limits {
    fn default() -> Self {
        Self { max_entries: 4096, max_bytes: 4 << 30 }
    }
}

#[derive(Debug, thiserror::Error)]
pub enum PackageError {
    #[error("{0}")]
    Invalid(String),
    #[error("{path}: {source}")]
    Io { path: PathBuf, source: io::Error },
}

fn io_at(path: &Path) -> impl FnOnce(io::Error) -> PackageError + '_ {
    move |source| PackageError::Io { path: path.to_owned(), source }
}

fn invalid(message: impl Into<String>) -> PackageError {
    PackageError::Invalid(message.into())
}

fn zip_error(e: zip::result::ZipError) -> PackageError {
    invalid(format!("the package is damaged: {e}"))
}

/// Files that are compressed already: storing them is faster and not larger.
fn already_compressed(name: &str) -> bool {
    let ext = name.rsplit_once('.').map(|(_, e)| e.to_ascii_lowercase()).unwrap_or_default();
    matches!(ext.as_str(), "png" | "jpg" | "jpeg" | "webp" | "gif" | "mp4" | "m4v" | "mov" | "mkv" | "webm" | "avi" | "wmv")
}

/// Packs the scene in `folder` (its `scene.json` and the assets it uses) into `out`.
pub fn export(folder: &Path, out: &Path) -> Result<(), PackageError> {
    let scene_file = folder.join("scene.json");
    let text = std::fs::read_to_string(&scene_file).map_err(io_at(&scene_file))?;
    let doc = SceneDocument::from_json(&text).map_err(|e| invalid(format!("{} is not a valid scene: {e}", scene_file.display())))?;
    doc.validate().map_err(|e| invalid(format!("{} is not a valid scene: {e}", scene_file.display())))?;
    let missing: Vec<&str> = doc.assets.iter().map(|a| a.path.as_str()).filter(|p| !folder.join(p).is_file()).collect();
    if !missing.is_empty() {
        return Err(invalid(format!("the scene uses files that are missing: {}", missing.join(", "))));
    }

    let tmp = out.with_extension("walrus.tmp");
    let file = File::create(&tmp).map_err(io_at(&tmp))?;
    let mut zip = ZipWriter::new(file);
    let deflate = SimpleFileOptions::default().compression_method(CompressionMethod::Deflated);
    let stored = SimpleFileOptions::default().compression_method(CompressionMethod::Stored).large_file(true);
    let manifest = serde_json::json!({ "walrus_package": PACKAGE_VERSION, "name": doc.name, "created_by": concat!("Walrus ", env!("CARGO_PKG_VERSION")) });
    let mut put = |name: &str, options: SimpleFileOptions, source: &mut dyn Read| -> Result<(), PackageError> {
        zip.start_file(name, options).map_err(zip_error)?;
        io::copy(source, &mut zip).map_err(io_at(out))?;
        Ok(())
    };
    put("manifest.json", deflate, &mut manifest.to_string().as_bytes())?;
    put("scene.json", deflate, &mut doc.to_json().as_bytes())?;
    for a in &doc.assets {
        let path = folder.join(&a.path);
        let mut f = File::open(&path).map_err(io_at(&path))?;
        put(&a.path, if already_compressed(&a.path) { stored } else { deflate }, &mut f)?;
    }
    let mut file = zip.finish().map_err(zip_error)?;
    file.flush().map_err(io_at(&tmp))?;
    drop(file);
    std::fs::rename(&tmp, out).map_err(io_at(out))
}

/// Unpacks `package` into a new folder under `into` and returns it. The
/// folder is named after the scene, or the file, and never replaces an existing one.
pub fn import(package: &Path, into: &Path, limits: Limits) -> Result<PathBuf, PackageError> {
    let file = File::open(package).map_err(io_at(package))?;
    let mut archive = ZipArchive::new(file).map_err(|e| invalid(format!("{} is not a Walrus package: {e}", package.display())))?;
    if archive.len() > limits.max_entries {
        return Err(invalid(format!("the package has {} files, more than the {} allowed", archive.len(), limits.max_entries)));
    }

    std::fs::create_dir_all(into).map_err(io_at(into))?;
    let staging = into.join(format!(
        ".import-{}-{}",
        std::process::id(),
        std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_nanos())
    ));
    std::fs::create_dir_all(&staging).map_err(io_at(&staging))?;
    let result = unpack(&mut archive, &staging, limits).and_then(|doc| {
        let stem = package.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_else(|| "scene".into());
        let name = if doc.name.trim().is_empty() { stem } else { doc.name.clone() };
        finish(&staging, into, &name)
    });
    if result.is_err() {
        let _ = std::fs::remove_dir_all(&staging);
    }
    result
}

fn unpack(archive: &mut ZipArchive<File>, staging: &Path, limits: Limits) -> Result<SceneDocument, PackageError> {
    let mut total = 0u64;
    let mut seen_scene = false;
    for i in 0..archive.len() {
        let mut entry = archive.by_index(i).map_err(zip_error)?;
        if entry.is_dir() {
            continue;
        }
        let Some(relative) = entry.enclosed_name() else {
            return Err(invalid(format!("the package has a file name that leaves its folder: {:?}", entry.name())));
        };
        let name = relative.to_string_lossy().replace('\\', "/");
        if entry.is_symlink() {
            return Err(invalid(format!("the package contains a link ({name}), which is not allowed")));
        }
        let allowed = name == "scene.json" || name == "manifest.json" || (name.starts_with("assets/") && !name.ends_with('/'));
        if !allowed {
            return Err(invalid(format!("the package contains {name}, which a Walrus package does not have")));
        }
        total = total.saturating_add(entry.size());
        if total > limits.max_bytes {
            return Err(invalid(format!("the package unpacks to more than {} MB", limits.max_bytes >> 20)));
        }
        seen_scene |= name == "scene.json";
        let target = staging.join(&name);
        if let Some(dir) = target.parent() {
            std::fs::create_dir_all(dir).map_err(io_at(dir))?;
        }
        let mut out = File::create(&target).map_err(io_at(&target))?;
        // The sizes in the header can lie; stop at what was promised.
        let promised = entry.size();
        let copied = io::copy(&mut (&mut entry).take(promised.saturating_add(1)), &mut out).map_err(io_at(&target))?;
        if copied > promised {
            return Err(invalid(format!("{name} is larger than the package says")));
        }
    }
    if !seen_scene {
        return Err(invalid("the package has no scene.json"));
    }
    let scene_file = staging.join("scene.json");
    let text = std::fs::read_to_string(&scene_file).map_err(io_at(&scene_file))?;
    let doc = SceneDocument::from_json(&text).map_err(|e| invalid(format!("the scene in the package is not valid: {e}")))?;
    doc.validate().map_err(|e| invalid(format!("the scene in the package is not valid: {e}")))?;
    if let Some(a) = doc.assets.iter().find(|a| !staging.join(&a.path).is_file()) {
        return Err(invalid(format!("the package is missing {}", a.path)));
    }
    Ok(doc)
}

/// Moves the staging folder to a free name under `into`.
fn finish(staging: &Path, into: &Path, name: &str) -> Result<PathBuf, PackageError> {
    let clean: String = name.trim().chars().map(|c| if c.is_alphanumeric() || matches!(c, ' ' | '-' | '_') { c } else { '_' }).collect();
    let clean = if clean.trim().is_empty() { "scene".to_owned() } else { clean.trim().to_owned() };
    let mut target = into.join(&clean);
    let mut n = 2;
    while target.exists() {
        target = into.join(format!("{clean} {n}"));
        n += 1;
    }
    std::fs::rename(staging, &target).map_err(io_at(&target))?;
    Ok(target)
}

#[cfg(test)]
mod tests {
    use super::*;
    use glam::Vec2;
    use walrus_scene::command::Command;
    use walrus_scene::document::{Asset, AssetId, Content, Node, NodeId};

    fn temp(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("walrus-package-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    /// A scene folder with one picture.
    fn scene_folder(dir: &Path) -> PathBuf {
        let folder = dir.join("My Scene");
        std::fs::create_dir_all(folder.join("assets")).unwrap();
        std::fs::write(folder.join("assets/sky.png"), vec![7u8; 10_000]).unwrap();
        std::fs::write(folder.join("assets/unused.png"), b"not packed").unwrap();
        let mut doc = SceneDocument::new(1920, 1080);
        doc.name = "My Scene".into();
        Command::AddAsset(Asset { id: AssetId(0), path: "assets/sky.png".into() }).apply(&mut doc).unwrap();
        Command::Insert {
            parent: None,
            index: 0,
            nodes: vec![Node::new(NodeId(1), Content::Image { asset: AssetId(0), size: Some(Vec2::new(100.0, 100.0)), crop: None })],
        }
        .apply(&mut doc)
        .unwrap();
        std::fs::write(folder.join("scene.json"), doc.to_json()).unwrap();
        folder
    }

    fn zip_with(path: &Path, files: &[(&str, &[u8])]) {
        let mut z = ZipWriter::new(File::create(path).unwrap());
        for (name, data) in files {
            z.start_file(*name, SimpleFileOptions::default()).unwrap();
            z.write_all(data).unwrap();
        }
        z.finish().unwrap();
    }

    #[test]
    fn a_scene_survives_a_round_trip_and_only_used_assets_travel() {
        let dir = temp("round");
        let folder = scene_folder(&dir);
        let package = dir.join("mine.walrus");
        export(&folder, &package).unwrap();
        let out = import(&package, &dir.join("imported"), Limits::default()).unwrap();
        assert_eq!(out.file_name().unwrap(), "My Scene");
        assert_eq!(std::fs::read_to_string(out.join("scene.json")).unwrap(), std::fs::read_to_string(folder.join("scene.json")).unwrap());
        assert_eq!(std::fs::read(out.join("assets/sky.png")).unwrap(), vec![7u8; 10_000]);
        assert!(!out.join("assets/unused.png").exists());
        // Importing again never replaces what is there.
        let again = import(&package, &dir.join("imported"), Limits::default()).unwrap();
        assert_ne!(again, out);
        assert!(out.join("scene.json").exists() && again.join("scene.json").exists());
        let leftovers: Vec<_> = std::fs::read_dir(dir.join("imported"))
            .unwrap()
            .filter_map(Result::ok)
            .filter(|e| e.file_name().to_string_lossy().starts_with('.'))
            .collect();
        assert!(leftovers.is_empty(), "no staging folder is left behind");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn exporting_a_scene_with_missing_files_says_which() {
        let dir = temp("missing");
        let folder = scene_folder(&dir);
        std::fs::remove_file(folder.join("assets/sky.png")).unwrap();
        let e = export(&folder, &dir.join("x.walrus")).unwrap_err().to_string();
        assert!(e.contains("assets/sky.png"), "{e}");
        assert!(!dir.join("x.walrus").exists() && !dir.join("x.walrus.tmp").exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn hostile_packages_are_refused_and_leave_nothing() {
        let dir = temp("hostile");
        let good_scene = std::fs::read(scene_folder(&dir).join("scene.json")).unwrap();
        type Case<'a> = (&'a str, Vec<(&'a str, &'a [u8])>, &'a str);
        let cases: Vec<Case> = vec![
            ("slip", vec![("scene.json", &good_scene), ("../evil.txt", b"x")], "leaves its folder"),
            ("absolute", vec![("scene.json", &good_scene), ("/evil.txt", b"x")], "does not have"),
            ("extra", vec![("scene.json", &good_scene), ("run.exe", b"MZ")], "does not have"),
            ("noscene", vec![("manifest.json", b"{}")], "no scene.json"),
            ("badscene", vec![("scene.json", b"{ not json")], "not valid"),
            ("missingasset", vec![("scene.json", &good_scene)], "missing assets/sky.png"),
        ];
        for (tag, files, expect) in cases {
            let package = dir.join(format!("{tag}.walrus"));
            zip_with(&package, &files);
            let e = import(&package, &dir.join("out"), Limits::default()).unwrap_err().to_string();
            assert!(e.contains(expect), "{tag}: {e}");
        }
        assert!(!dir.join("evil.txt").exists());
        let entries: Vec<_> = std::fs::read_dir(dir.join("out")).unwrap().collect();
        assert!(entries.is_empty(), "failed imports leave no folder behind: {entries:?}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn size_and_count_limits_apply_and_non_packages_are_not_packages() {
        let dir = temp("limits");
        let folder = scene_folder(&dir);
        let package = dir.join("p.walrus");
        export(&folder, &package).unwrap();
        let few = Limits { max_entries: 2, ..Limits::default() };
        assert!(import(&package, &dir.join("out"), few).unwrap_err().to_string().contains("more than the 2 allowed"));
        let small = Limits { max_bytes: 100, ..Limits::default() };
        assert!(import(&package, &dir.join("out"), small).unwrap_err().to_string().contains("unpacks to more than"));
        let junk = dir.join("junk.walrus");
        std::fs::write(&junk, b"this is not a zip").unwrap();
        assert!(import(&junk, &dir.join("out"), Limits::default()).unwrap_err().to_string().contains("not a Walrus package"));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
