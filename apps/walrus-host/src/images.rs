//! Wallpaper images: decoding off the render thread, and the set of images
//! currently on the GPU.
//!
//! Each image file is decoded once, downscaled to the largest size any
//! output needs (so an 8K photo on 1080p monitors costs 1080p of memory),
//! uploaded, and freed as soon as no output shows it.

use crossbeam_channel::{Receiver, Sender};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::thread::JoinHandle;
use walrus_core::SizeU;
use walrus_media::image::{DecodedImage, load_image};
use walrus_platform::wait::Wake;
use walrus_render::{Gpu, TextureKey, TextureStore};

/// A decode request.
#[derive(Debug)]
struct Job {
    key: TextureKey,
    path: PathBuf,
    cover: Option<SizeU>,
}

/// A finished decode.
#[derive(Debug)]
pub struct Loaded {
    key: TextureKey,
    path: PathBuf,
    result: walrus_media::Result<DecodedImage>,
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
                let result = load_image(&job.path, job.cover);
                if res_tx.send(Loaded { key: job.key, path: job.path, result }).is_err() {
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

/// What an output can draw for an image right now.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ImageState {
    Ready { key: TextureKey, size: SizeU },
    Loading,
    Failed,
}

#[derive(Debug)]
struct Ready {
    key: TextureKey,
    size: SizeU,
    need: Need,
}

#[derive(Debug)]
struct Entry {
    ready: Option<Ready>,
    /// Decode in flight (its key and what it was requested for).
    pending: Option<(TextureKey, Need)>,
    failed: bool,
}

/// Images on the GPU, keyed by file path.
#[derive(Debug, Default)]
pub struct ImageSet {
    entries: HashMap<PathBuf, Entry>,
    next_key: u64,
}

impl ImageSet {
    /// Makes the set match `needs`: starts decodes for new images or images
    /// that must be sharper, and frees images nobody shows any more.
    pub fn plan(&mut self, needs: &HashMap<PathBuf, Need>, loader: &ImageLoader, textures: &mut TextureStore) {
        self.entries.retain(|path, entry| {
            let keep = needs.contains_key(path);
            if !keep {
                if let Some(r) = &entry.ready {
                    textures.remove(r.key);
                }
                tracing::debug!("image no longer shown: {}", path.display());
            }
            keep
        });
        for (path, &need) in needs {
            let entry = self.entries.entry(path.clone()).or_insert(Entry { ready: None, pending: None, failed: false });
            let have = entry.pending.map(|(_, n)| n).or(entry.ready.as_ref().map(|r| r.need));
            if have.is_some_and(|h| h.satisfies(need)) {
                continue;
            }
            self.next_key += 1;
            let key = TextureKey(self.next_key);
            entry.pending = Some((key, need));
            entry.failed = false;
            loader.request(Job { key, path: path.clone(), cover: need.0 });
        }
    }

    /// Uploads a finished decode. Returns true if an image changed (outputs
    /// showing it need a redraw).
    pub fn finish(&mut self, loaded: Loaded, gpu: &Gpu, textures: &mut TextureStore) -> bool {
        let Some(entry) = self.entries.get_mut(&loaded.path) else { return false };
        let Some((key, need)) = entry.pending.filter(|(k, _)| *k == loaded.key) else {
            return false; // superseded by a newer request
        };
        entry.pending = None;
        match loaded.result {
            Ok(img) => {
                textures.upload_rgba8(&gpu.device, &gpu.queue, key, img.size, &img.pixels);
                if let Some(old) = entry.ready.replace(Ready { key, size: img.size, need }) {
                    textures.remove(old.key);
                }
                entry.failed = false;
                tracing::info!(
                    "image {} ready: {}x{} (file {}x{})",
                    loaded.path.display(),
                    img.size.width,
                    img.size.height,
                    img.source_size.width,
                    img.source_size.height
                );
            }
            Err(e) => {
                tracing::error!("{e}");
                if entry.ready.is_none() {
                    entry.failed = true;
                }
            }
        }
        true
    }

    pub fn state(&self, path: &Path) -> ImageState {
        match self.entries.get(path) {
            Some(Entry { ready: Some(r), .. }) => ImageState::Ready { key: r.key, size: r.size },
            Some(Entry { failed: true, .. }) => ImageState::Failed,
            _ => ImageState::Loading,
        }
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
