//! Scenes the host shows.
//!
//! The host loads the compiled binary form of a scene from its cache in
//! `%LOCALAPPDATA%\Walrus\cache\scenes`. When the cache is missing or older
//! than `scene.json` (for example after the file was edited by hand), the
//! scene is compiled once and the cache rewritten, so later starts skip JSON
//! entirely. The studio will normally write the cache itself when it saves.

use anyhow::Context;
use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;
use walrus_scene::{CompiledScene, SceneDocument};

/// A scene ready to evaluate.
#[derive(Debug)]
pub struct LoadedScene {
    /// The `scene.json` it came from.
    pub file: PathBuf,
    /// Identifies the version of `file` it was compiled from.
    pub stamp: u64,
    pub scene: CompiledScene,
}

/// `path` itself, or `path/scene.json` when `path` is a folder.
pub fn scene_file(path: &Path) -> PathBuf {
    if path.is_dir() { path.join("scene.json") } else { path.to_owned() }
}

/// Identifies the current version of `file` (path, size, modification time).
pub fn stamp(file: &Path) -> std::io::Result<u64> {
    let meta = std::fs::metadata(file)?;
    let modified = meta.modified()?.duration_since(UNIX_EPOCH).map_or(0, |d| d.as_nanos() as u64);
    let mut h = Fnv::default();
    h.write(file.to_string_lossy().to_lowercase().as_bytes());
    h.write(&meta.len().to_le_bytes());
    h.write(&modified.to_le_bytes());
    Ok(h.0)
}

/// Loads the scene at `path` (a `scene.json` or its folder), from the cache
/// when it is up to date.
pub fn load(path: &Path, cache_dir: &Path) -> anyhow::Result<LoadedScene> {
    let file = scene_file(path);
    let stamp = stamp(&file).with_context(|| format!("could not read {}", file.display()))?;
    let cache = cache_dir.join(format!("{:016x}.bin", Fnv::hash(file.to_string_lossy().to_lowercase().as_bytes())));
    if let Some(scene) = std::fs::read(&cache).ok().and_then(|bytes| CompiledScene::from_bytes(&bytes, stamp)) {
        tracing::debug!("scene {} loaded from its cache", file.display());
        return Ok(LoadedScene { file, stamp, scene });
    }

    let text = std::fs::read_to_string(&file).with_context(|| format!("could not read {}", file.display()))?;
    let doc = SceneDocument::from_json(&text).with_context(|| format!("{} could not be loaded", file.display()))?;
    let dir = file.parent().unwrap_or(Path::new("."));
    let scene = CompiledScene::compile(&doc, dir)?;
    tracing::info!("compiled scene {} ({} nodes, {} assets)", file.display(), scene.nodes.len(), scene.assets.len());
    if let Err(e) = write_atomically(&cache, &scene.to_bytes(stamp)) {
        // Not fatal: the scene is compiled again next time.
        tracing::warn!("could not write the scene cache {}: {e}", cache.display());
    }
    Ok(LoadedScene { file, stamp, scene })
}

fn write_atomically(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let tmp = path.with_extension("tmp");
    std::fs::write(&tmp, bytes)?;
    std::fs::rename(&tmp, path)
}

/// FNV-1a, 64 bit: a stable hash for cache file names and stamps (the
/// standard library's hasher may change between Rust releases).
#[derive(Clone, Copy)]
struct Fnv(u64);

impl Default for Fnv {
    fn default() -> Self {
        Fnv(0xcbf2_9ce4_8422_2325)
    }
}

impl Fnv {
    fn write(&mut self, bytes: &[u8]) {
        for b in bytes {
            self.0 ^= *b as u64;
            self.0 = self.0.wrapping_mul(0x0000_0100_0000_01b3);
        }
    }

    fn hash(bytes: &[u8]) -> u64 {
        let mut h = Fnv::default();
        h.write(bytes);
        h.0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SCENE: &str = r##"{
        "format_version": 1,
        "canvas": { "width": 100, "height": 50, "background": "#102030" },
        "root": [1],
        "nodes": [{ "id": 1, "content": { "type": "solid", "size": [10, 10], "color": "#ffffff" } }]
    }"##;

    #[test]
    fn compiles_once_then_loads_from_the_cache() {
        let dir = std::env::temp_dir().join(format!("walrus-scenes-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let scene_dir = dir.join("Aurora");
        std::fs::create_dir_all(&scene_dir).unwrap();
        std::fs::write(scene_dir.join("scene.json"), SCENE).unwrap();
        let cache = dir.join("cache");

        let first = load(&scene_dir, &cache).unwrap();
        assert_eq!(first.scene.nodes.len(), 1);
        assert_eq!(std::fs::read_dir(&cache).unwrap().count(), 1);

        // The cache holds the compiled scene for this version of the file.
        let cached = std::fs::read_dir(&cache).unwrap().next().unwrap().unwrap().path();
        let bytes = std::fs::read(&cached).unwrap();
        assert!(CompiledScene::from_bytes(&bytes, first.stamp).is_some());

        // Editing the file changes the stamp, so the scene is compiled again.
        std::fs::write(scene_dir.join("scene.json"), SCENE.replace("[10, 10]", "[20, 10]")).unwrap();
        let second = load(&scene_dir.join("scene.json"), &cache).unwrap();
        assert_ne!(second.stamp, first.stamp);
        assert!(matches!(second.scene.nodes[0].kind, walrus_scene::compiled::Kind::Solid { size, .. } if size.x == 20.0));

        std::fs::write(scene_dir.join("scene.json"), "{ not json").unwrap();
        assert!(load(&scene_dir, &cache).is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn fnv_matches_reference_values() {
        assert_eq!(Fnv::hash(b""), 0xcbf2_9ce4_8422_2325);
        assert_eq!(Fnv::hash(b"a"), 0xaf63_dc4c_8601_ec8c);
    }
}
