//! Hardware video playback.
//!
//! A [`VideoPlayer`] owns one decode thread (Media Foundation, D3D11) and a
//! small ring of GPU textures shared with the render device. The render thread
//! calls [`VideoPlayer::update`] with the time it is about to present; the
//! player picks the newest decoded frame due at that time and returns the
//! texture to draw. Pacing is driven by presentation timestamps, so a video
//! spanned or mirrored across a 60 Hz and a 144 Hz monitor is decoded once and
//! each output simply samples the frame due at its own present time.

mod mf;

use crate::Result;
use std::collections::VecDeque;
use std::path::Path;
use std::sync::{Arc, Condvar, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};
use walrus_core::SizeU;
use walrus_render::interop::{SharedFence, VideoInterop};
use walrus_render::{Gpu, TextureKey, TextureStore};

/// Number of shared frame textures. One is displayed, up to [`DECODE_AHEAD`]
/// wait in the queue and one is being written.
pub const SLOTS: usize = 4;
/// How many decoded frames may wait ahead of the presentation clock.
const DECODE_AHEAD: usize = 2;
/// If presentation falls further behind than this (e.g. after the machine was
/// busy), the clock jumps forward instead of fast-forwarding.
const MAX_LAG: Duration = Duration::from_millis(250);

#[derive(Clone, Debug)]
pub struct VideoInfo {
    pub size: SizeU,
    /// Nominal frame rate, if the container reports one.
    pub frame_rate: Option<f64>,
    pub duration: Option<Duration>,
    /// True when Media Foundation picked a hardware decoder.
    pub hardware: bool,
}

#[derive(Clone, Copy, Debug)]
struct Frame {
    slot: usize,
    /// Media time, monotonic across loops.
    pts: Duration,
    /// Value of the ready fence once the frame's copy has finished on the GPU.
    ready: u64,
}

#[derive(Debug, Default)]
struct State {
    queue: VecDeque<Frame>,
    displayed: Option<usize>,
    /// Release-fence value guarding each slot (decoder waits for it before writing).
    slot_release: [u64; SLOTS],
    paused: bool,
    stop: bool,
    error: Option<String>,
}

type WakeFn = Box<dyn Fn() + Send + Sync>;

struct Shared {
    state: Mutex<State>,
    cond: Condvar,
    wake: WakeFn,
}

impl std::fmt::Debug for Shared {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Shared").field("state", &self.state).finish_non_exhaustive()
    }
}

/// Maps wall-clock instants to media time.
#[derive(Clone, Copy, Debug)]
struct Clock {
    anchor: Instant,
    media: Duration,
}

impl Clock {
    fn media_at(&self, now: Instant) -> Duration {
        self.media + now.saturating_duration_since(self.anchor)
    }
    fn instant_of(&self, media: Duration) -> Instant {
        self.anchor + media.saturating_sub(self.media)
    }
}

#[derive(Debug)]
pub struct VideoPlayer {
    shared: Arc<Shared>,
    thread: Option<JoinHandle<()>>,
    keys: [TextureKey; SLOTS],
    ready_fence: SharedFence,
    release_fence: SharedFence,
    release_value: std::cell::Cell<u64>,
    clock: Option<Clock>,
    paused_media: Option<Duration>,
    current: Option<Frame>,
    info: VideoInfo,
}

impl VideoPlayer {
    /// Opens `path`, creates the shared frame textures and registers them in
    /// `textures` under `keys`, and starts decoding (looping).
    ///
    /// `wake` is called from the decode thread whenever a new frame becomes
    /// available, so the render scheduler can sleep in between.
    pub fn open(
        path: &Path,
        gpu: &Gpu,
        interop: &VideoInterop,
        textures: &mut TextureStore,
        keys: [TextureKey; SLOTS],
        wake: impl Fn() + Send + Sync + 'static,
    ) -> Result<Self> {
        let ready_fence = interop.create_shared_fence()?;
        let release_fence = interop.create_shared_fence()?;
        let decoder = mf::Decoder::open(path, interop.adapter_luid(), &ready_fence, &release_fence)?;
        let info = decoder.info().clone();

        for (i, key) in keys.iter().enumerate() {
            let handle = decoder.slot_handle(i);
            // SAFETY: the decoder created this handle for a B8G8R8A8 2D texture
            // of `info.size` on the same adapter, with shader-resource binding.
            let texture = unsafe { interop.import_texture(gpu, handle, info.size, wgpu::TextureFormat::Bgra8Unorm, "video frame")? };
            textures.insert_texture(&gpu.device, *key, texture, None, walrus_render::SampleFlags { decode_srgb: true, force_opaque: true });
        }
        decoder.close_slot_handles();

        let shared = Arc::new(Shared { state: Mutex::new(State::default()), cond: Condvar::new(), wake: Box::new(wake) });
        let thread_shared = shared.clone();
        let thread = std::thread::Builder::new()
            .name("walrus-video".into())
            .spawn(move || decoder.run(thread_shared))
            .map_err(|e| crate::MediaError::Video(format!("could not start decode thread: {e}")))?;
        tracing::info!(
            "video {}: {}x{}, {:?} fps, {:?}, hardware decode: {}",
            path.display(),
            info.size.width,
            info.size.height,
            info.frame_rate,
            info.duration,
            info.hardware
        );
        Ok(Self {
            shared,
            thread: Some(thread),
            keys,
            ready_fence,
            release_fence,
            release_value: std::cell::Cell::new(0),
            clock: None,
            paused_media: None,
            current: None,
            info,
        })
    }

    pub fn info(&self) -> &VideoInfo {
        &self.info
    }

    pub fn texture_keys(&self) -> [TextureKey; SLOTS] {
        self.keys
    }

    /// Error reported by the decode thread, if it stopped.
    pub fn error(&self) -> Option<String> {
        self.shared.state.lock().unwrap().error.clone()
    }

    /// Picks the frame due at `now` and returns its texture.
    /// Returns `None` until the first frame is decoded.
    pub fn update(&mut self, now: Instant) -> Option<TextureKey> {
        let mut st = self.shared.state.lock().unwrap();
        if self.paused_media.is_none() {
            if self.clock.is_none()
                && let Some(first) = st.queue.front()
            {
                self.clock = Some(Clock { anchor: now, media: first.pts });
            }
            if let Some(clock) = self.clock {
                let media_now = clock.media_at(now);
                let mut newest = None;
                while st.queue.front().is_some_and(|f| f.pts <= media_now) {
                    newest = st.queue.pop_front();
                }
                if let Some(f) = newest {
                    if media_now.saturating_sub(f.pts) > MAX_LAG {
                        // Fell behind (machine busy, decoder starved): re-anchor
                        // instead of rushing through frames.
                        self.clock = Some(Clock { anchor: now, media: f.pts });
                    }
                    self.current = Some(f);
                    st.displayed = Some(f.slot);
                    self.shared.cond.notify_all();
                }
            }
        }
        self.current.map(|f| self.keys[f.slot])
    }

    /// When the next frame should be shown, if one is already decoded.
    /// When nothing is queued, the decode thread calls `wake` on arrival.
    pub fn next_frame_at(&self) -> Option<Instant> {
        if self.paused_media.is_some() {
            return None;
        }
        let st = self.shared.state.lock().unwrap();
        match (self.clock, st.queue.front()) {
            (Some(c), Some(f)) => Some(c.instant_of(f.pts)),
            (None, Some(_)) => Some(Instant::now()),
            _ => None,
        }
    }

    /// Call right before submitting work that samples the current frame.
    pub fn before_submit(&self, interop: &VideoInterop) {
        if let Some(f) = self.current {
            interop.queue_wait(&self.ready_fence, f.ready);
        }
    }

    /// Call right after submitting work that sampled the current frame.
    pub fn after_submit(&self, interop: &VideoInterop) {
        if let Some(f) = self.current {
            let v = self.release_value.get() + 1;
            self.release_value.set(v);
            interop.queue_signal(&self.release_fence, v);
            self.shared.state.lock().unwrap().slot_release[f.slot] = v;
        }
    }

    /// Pauses or resumes decoding and the presentation clock. While paused the
    /// decode thread sleeps and the last frame stays on screen.
    pub fn set_paused(&mut self, paused: bool, now: Instant) {
        if paused == self.paused_media.is_some() {
            return;
        }
        if paused {
            self.paused_media = Some(self.clock.map(|c| c.media_at(now)).unwrap_or_default());
        } else if let Some(m) = self.paused_media.take()
            && self.clock.is_some()
        {
            self.clock = Some(Clock { anchor: now, media: m });
        }
        let mut st = self.shared.state.lock().unwrap();
        st.paused = paused;
        self.shared.cond.notify_all();
    }

    pub fn is_paused(&self) -> bool {
        self.paused_media.is_some()
    }
}

impl Drop for VideoPlayer {
    fn drop(&mut self) {
        {
            let mut st = self.shared.state.lock().unwrap();
            st.stop = true;
            self.shared.cond.notify_all();
        }
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

/// What the decode thread sees of the shared state.
impl Shared {
    /// Blocks until a frame may be decoded. Returns `None` when stopping,
    /// otherwise the slot to write and the release value to wait for.
    fn wait_for_slot(&self, next_slot: &mut usize) -> Option<(usize, u64)> {
        let mut st = self.state.lock().unwrap();
        loop {
            if st.stop {
                return None;
            }
            if !st.paused && st.queue.len() < DECODE_AHEAD {
                for _ in 0..SLOTS {
                    let s = *next_slot;
                    *next_slot = (*next_slot + 1) % SLOTS;
                    if st.displayed != Some(s) && !st.queue.iter().any(|f| f.slot == s) {
                        return Some((s, st.slot_release[s]));
                    }
                }
            }
            st = self.cond.wait(st).unwrap();
        }
    }

    fn push_frame(&self, slot: usize, pts: Duration, ready: u64) {
        self.state.lock().unwrap().queue.push_back(Frame { slot, pts, ready });
        (self.wake)();
    }

    fn fail(&self, message: String) {
        tracing::error!("video decode stopped: {message}");
        self.state.lock().unwrap().error = Some(message);
        (self.wake)();
    }

    fn should_stop(&self) -> bool {
        self.state.lock().unwrap().stop
    }
}
