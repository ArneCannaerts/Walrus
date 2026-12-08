//! Videos the host plays.
//!
//! Each video file is decoded by one [`VideoPlayer`], however many outputs or
//! scene nodes show it, so spanned and mirrored videos stay in sync and cost
//! one decoder. A player runs only while some visible output shows it; while
//! nothing does, its decode thread sleeps and the last frame stays on screen.
//! While nothing can be seen at all (displays off, session locked) the players
//! are closed, which frees the decoders' memory, and reopened afterwards.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::time::Instant;
use walrus_core::SizeU;
use walrus_media::video::VideoPlayer;
use walrus_platform::wait::Wake;
use walrus_render::interop::VideoInterop;
use walrus_render::{Gpu, TextureKey, TextureStore};

/// Video textures use keys from here up, so they never collide with images.
const KEY_BASE: u64 = 1 << 62;

#[derive(Debug)]
enum Entry {
    Playing(Box<VideoPlayer>),
    /// Could not be opened, or decoding stopped; reported once.
    Failed,
    /// Closed while nothing is visible; reopened by [`VideoSet::set_suspended`].
    Suspended,
}

/// The current frame of a video.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct VideoFrame {
    pub key: TextureKey,
    pub size: SizeU,
}

#[derive(Debug, Default)]
pub struct VideoSet {
    entries: HashMap<PathBuf, Entry>,
    interop: Option<VideoInterop>,
    next_key: u64,
    suspended: bool,
}

impl VideoSet {
    /// Opens players for newly wanted files and closes the ones no longer
    /// shown. Returns true if anything changed.
    pub fn plan(&mut self, wanted: &HashSet<PathBuf>, gpu: &Gpu, textures: &mut TextureStore, wake: &Wake) -> bool {
        let before = self.entries.len();
        self.entries.retain(|path, entry| {
            let keep = wanted.contains(path);
            if !keep {
                tracing::debug!("video no longer shown: {}", path.display());
                if let Entry::Playing(p) = entry {
                    textures.remove(p.texture_key());
                }
            }
            keep
        });
        let mut changed = self.entries.len() != before;
        for path in wanted {
            if self.entries.contains_key(path) {
                continue;
            }
            changed = true;
            let entry = if self.suspended { Entry::Suspended } else { self.open_entry(path, gpu, textures, wake) };
            self.entries.insert(path.clone(), entry);
        }
        if self.entries.is_empty() {
            self.interop = None; // nothing to share frames with
        }
        changed
    }

    /// Closes every player while `suspended` (nothing can be seen) and
    /// reopens them afterwards; playback restarts from the beginning.
    /// Returns true if anything changed.
    pub fn set_suspended(&mut self, suspended: bool, gpu: &Gpu, textures: &mut TextureStore, wake: &Wake) -> bool {
        if suspended == self.suspended {
            return false;
        }
        self.suspended = suspended;
        if suspended {
            tracing::debug!("closing videos while nothing is visible");
            for entry in self.entries.values_mut() {
                if let Entry::Playing(p) = entry {
                    textures.remove(p.texture_key());
                    *entry = Entry::Suspended;
                }
            }
            self.interop = None;
        } else {
            let paths: Vec<PathBuf> = self.entries.iter().filter(|(_, e)| matches!(e, Entry::Suspended)).map(|(p, _)| p.clone()).collect();
            for path in paths {
                let entry = self.open_entry(&path, gpu, textures, wake);
                self.entries.insert(path, entry);
            }
        }
        true
    }

    fn open_entry(&mut self, path: &Path, gpu: &Gpu, textures: &mut TextureStore, wake: &Wake) -> Entry {
        match self.open(path, gpu, textures, wake) {
            Ok(p) => Entry::Playing(Box::new(p)),
            Err(e) => {
                tracing::error!("{}: {e}", path.display());
                Entry::Failed
            }
        }
    }

    fn open(&mut self, path: &Path, gpu: &Gpu, textures: &mut TextureStore, wake: &Wake) -> anyhow::Result<VideoPlayer> {
        if self.interop.is_none() {
            self.interop = Some(VideoInterop::new(gpu)?);
        }
        let interop = self.interop.as_ref().expect("created above");
        let key = TextureKey(KEY_BASE + self.next_key);
        self.next_key += 1;
        let wake = wake.clone();
        Ok(VideoPlayer::open(path, gpu, interop, textures, key, move || wake.wake())?)
    }

    /// Drops every player (before the GPU device they use goes away).
    pub fn clear(&mut self) {
        self.entries.clear();
        self.interop = None;
    }

    /// Plays the videos in `visible` and pauses the rest.
    pub fn set_playing(&mut self, visible: &HashSet<&Path>, now: Instant) {
        for (path, entry) in &mut self.entries {
            if let Entry::Playing(p) = entry {
                p.set_paused(!visible.contains(path.as_path()), now);
            }
        }
    }

    /// Picks the frame due at `now` for every video and converts new ones
    /// (GPU work submitted right away). Call once per drawing pass, before
    /// submitting the drawing, so every output shows the same frame.
    pub fn update(&mut self, now: Instant) {
        for (path, entry) in &mut self.entries {
            if let Entry::Playing(p) = entry {
                if let Some(e) = p.error() {
                    tracing::error!("{}: {e}", path.display());
                    *entry = Entry::Failed;
                    continue;
                }
                p.update(now);
            }
        }
    }

    /// The frame to draw for `path` right now (`None` until the first frame
    /// is decoded, or if the video failed).
    pub fn frame(&self, path: &Path) -> Option<VideoFrame> {
        match self.entries.get(path)? {
            Entry::Playing(p) => p.current_key().map(|key| VideoFrame { key, size: p.info().size }),
            Entry::Failed | Entry::Suspended => None,
        }
    }

    /// Whether `path` will never produce frames.
    pub fn failed(&self, path: &Path) -> bool {
        matches!(self.entries.get(path), Some(Entry::Failed))
    }

    /// When `path` shows its next frame, if one is decoded already. When
    /// none is, the decode thread wakes the engine as soon as it is.
    pub fn next_frame_at(&self, path: &Path) -> Option<Instant> {
        match self.entries.get(path)? {
            Entry::Playing(p) => p.next_frame_at(),
            Entry::Failed | Entry::Suspended => None,
        }
    }
}
