//! Wallpaper images: decoding off the render thread, and the set of images
//! currently on the GPU.
//!
//! Each image file is decoded once, downscaled to the largest size any
//! output needs (so an 8K photo on 1080p monitors costs 1080p of memory),
//! uploaded, and freed as soon as no output shows it. Animated images are
//! decoded to one texture per frame.

use crossbeam_channel::{Receiver, Sender};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::thread::JoinHandle;
use walrus_core::{NextChange, SizeU};
use walrus_media::animated::{AnimatedImage, FrameTimeline, load_animated};
use walrus_media::image::{DecodedImage, load_image};
use walrus_platform::wait::Wake;
use walrus_render::{Gpu, TextureKey, TextureStore};

/// Most memory one animation may take on the GPU; longer or larger ones are
/// stored at a lower resolution.
const ANIMATION_BUDGET: usize = 256 << 20;

/// Whether a file is shown as a still picture or played as an animation.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ImageKind {
    Still,
    Animated,
}

/// An image file as one kind.
pub type ImageRef = (PathBuf, ImageKind);

/// A decode request.
#[derive(Debug)]
struct Job {
    id: u64,
    path: PathBuf,
    kind: ImageKind,
    cover: Option<SizeU>,
}

#[derive(Debug)]
enum Decoded {
    Still(DecodedImage),
    Animated(AnimatedImage),
}

/// A finished decode.
#[derive(Debug)]
pub struct Loaded {
    id: u64,
    path: PathBuf,
    kind: ImageKind,
    result: walrus_media::Result<Decoded>,
}

/// One background thread that decodes images in request order.
#[derive(Debug)]
pub struct ImageLoader {
    jobs: Option<Sender<Job>>,
    results: Receiver<Loaded>,
    thread: Option<JoinHandle<()>>,
}

impl ImageLoader {
    /// `wake` is called whenever a result is ready.
    pub fn new(wake: Wake) -> std::io::Result<Self> {
        let (job_tx, job_rx) = crossbeam_channel::unbounded::<Job>();
        let (res_tx, res_rx) = crossbeam_channel::unbounded();
        let thread = std::thread::Builder::new().name("walrus-images".into()).spawn(move || {
            for job in job_rx {
                let result = match job.kind {
                    ImageKind::Still => load_image(&job.path, job.cover).map(Decoded::Still),
                    ImageKind::Animated => load_animated(&job.path, job.cover, ANIMATION_BUDGET).map(Decoded::Animated),
                };
                if res_tx.send(Loaded { id: job.id, path: job.path, kind: job.kind, result }).is_err() {
                    break;
                }
                wake.wake();
            }
        })?;
        Ok(Self { jobs: Some(job_tx), results: res_rx, thread: Some(thread) })
    }

    fn request(&self, job: Job) {
        if let Some(jobs) = &self.jobs {
            // The thread only ends when we drop the sender.
            let _ = jobs.send(job);
        }
    }

    pub fn try_recv(&self) -> Option<Loaded> {
        self.results.try_recv().ok()
    }
}

impl Drop for ImageLoader {
    fn drop(&mut self) {
        self.jobs = None; // ends the thread's loop after the current job
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

/// How large an image must be to look sharp everywhere it is shown.
/// `None` means "original size" (center and tile show source pixels 1:1).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Need(pub Option<SizeU>);

impl Need {
    /// The smallest need that satisfies both.
    pub fn union(self, other: Need) -> Need {
        match (self.0, other.0) {
            (Some(a), Some(b)) => Need(Some(SizeU::new(a.width.max(b.width), a.height.max(b.height)))),
            _ => Need(None),
        }
    }

    /// Whether an image decoded for `self` is good enough for `wanted`.
    fn satisfies(self, wanted: Need) -> bool {
        match (self.0, wanted.0) {
            (None, _) => true,
            (Some(_), None) => false,
            (Some(have), Some(want)) => have.width >= want.width && have.height >= want.height,
        }
    }
}

/// What an output can draw for a still image right now.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ImageState {
    Ready { key: TextureKey, size: SizeU },
    Loading,
    Failed,
}

/// An image on the GPU.
#[derive(Debug)]
struct Ready {
    /// One texture per frame (one for a still image).
    frames: Vec<TextureKey>,
    size: SizeU,
    source_size: SizeU,
    timeline: Option<FrameTimeline>,
    need: Need,
}

#[derive(Debug, Default)]
struct Entry {
    ready: Option<Ready>,
    /// Decode in flight: its request id and what it was requested for.
    pending: Option<(u64, Need)>,
    failed: bool,
}

/// Images on the GPU, keyed by file and kind.
#[derive(Debug, Default)]
pub struct ImageSet {
    entries: HashMap<ImageRef, Entry>,
    next_request: u64,
    next_key: u64,
}

impl ImageSet {
    /// Makes the set match `needs`: starts decodes for new images or images
    /// that must be sharper, and frees images nobody shows any more.
    pub fn plan(&mut self, needs: &HashMap<ImageRef, Need>, loader: &ImageLoader, textures: &mut TextureStore) {
        self.entries.retain(|image, entry| {
            let keep = needs.contains_key(image);
            if !keep {
                free(entry.ready.take(), textures);
                tracing::debug!("image no longer shown: {}", image.0.display());
            }
            keep
        });
        for (image, &need) in needs {
            let entry = self.entries.entry(image.clone()).or_default();
            let have = entry.pending.map(|(_, n)| n).or(entry.ready.as_ref().map(|r| r.need));
            if have.is_some_and(|h| h.satisfies(need)) {
                continue;
            }
            self.next_request += 1;
            entry.pending = Some((self.next_request, need));
            entry.failed = false;
            loader.request(Job { id: self.next_request, path: image.0.clone(), kind: image.1, cover: need.0 });
        }
    }

    /// Uploads a finished decode. Returns true if an image changed (outputs
    /// showing it need a redraw).
    pub fn finish(&mut self, loaded: Loaded, gpu: &Gpu, textures: &mut TextureStore) -> bool {
        let Some(entry) = self.entries.get_mut(&(loaded.path.clone(), loaded.kind)) else { return false };
        let Some((_, need)) = entry.pending.filter(|(id, _)| *id == loaded.id) else {
            return false; // superseded by a newer request
        };
        entry.pending = None;
        let mut upload = |size: SizeU, pixels: &[u8]| {
            self.next_key += 1;
            let key = TextureKey(self.next_key);
            textures.upload_rgba8(&gpu.device, &gpu.queue, key, size, pixels);
            key
        };
        let ready = match loaded.result {
            Ok(Decoded::Still(img)) => {
                Ready { frames: vec![upload(img.size, &img.pixels)], size: img.size, source_size: img.source_size, timeline: None, need }
            }
            Ok(Decoded::Animated(anim)) => Ready {
                frames: anim.frames.iter().map(|f| upload(anim.size, f)).collect(),
                size: anim.size,
                source_size: anim.source_size,
                timeline: Some(anim.timeline),
                need,
            },
            Err(e) => {
                tracing::error!("{e}");
                if entry.ready.is_none() {
                    entry.failed = true;
                    return true;
                }
                return false;
            }
        };
        tracing::info!(
            "image {} ready: {}x{} (file {}x{}){}",
            loaded.path.display(),
            ready.size.width,
            ready.size.height,
            ready.source_size.width,
            ready.source_size.height,
            match &ready.timeline {
                Some(t) => format!(", {} frames, {:.2} s loop", t.frame_count(), t.duration()),
                None => String::new(),
            }
        );
        free(entry.ready.replace(ready), textures);
        entry.failed = false;
        true
    }

    /// A still image for a plain wallpaper.
    pub fn state(&self, path: &Path) -> ImageState {
        match self.entries.get(&(path.to_owned(), ImageKind::Still)) {
            Some(Entry { ready: Some(r), .. }) => ImageState::Ready { key: r.frames[0], size: r.size },
            Some(Entry { failed: true, .. }) => ImageState::Failed,
            _ => ImageState::Loading,
        }
    }

    /// Whether `image` is still being decoded for the first time.
    pub fn is_loading(&self, image: &ImageRef) -> bool {
        self.entries.get(image).is_some_and(|e| e.ready.is_none() && !e.failed)
    }

    /// The texture of a still image and the file's pixel size.
    pub fn still(&self, path: &Path) -> Option<(TextureKey, SizeU)> {
        let r = self.entries.get(&(path.to_owned(), ImageKind::Still))?.ready.as_ref()?;
        Some((r.frames[0], r.source_size))
    }

    /// The frame of an animation shown at `t` (seconds on its own clock),
    /// the file's pixel size, and when the next frame is due.
    pub fn frame(&self, path: &Path, t: f64) -> Option<(TextureKey, SizeU, NextChange)> {
        let r = self.entries.get(&(path.to_owned(), ImageKind::Animated))?.ready.as_ref()?;
        let (i, next) = r.timeline.as_ref().map_or((0, NextChange::Never), |tl| tl.frame_at(t));
        Some((r.frames[i], r.source_size, next))
    }
}

fn free(ready: Option<Ready>, textures: &mut TextureStore) {
    for key in ready.into_iter().flat_map(|r| r.frames) {
        textures.remove(key);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn need_union_and_satisfaction() {
        let a = Need(Some(SizeU::new(1920, 1080)));
        let b = Need(Some(SizeU::new(1080, 1920)));
        let both = a.union(b);
        assert_eq!(both, Need(Some(SizeU::new(1920, 1920))));
        assert!(both.satisfies(a) && both.satisfies(b));
        assert!(!a.satisfies(b));
        assert_eq!(a.union(Need(None)), Need(None));
        assert!(Need(None).satisfies(a));
        assert!(!a.satisfies(Need(None)));
    }
}
