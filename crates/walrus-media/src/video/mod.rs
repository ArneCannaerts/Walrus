//! Hardware video playback.
//!
//! A [`VideoPlayer`] owns one decode thread (Media Foundation, D3D11) and a
//! small ring of GPU textures (*slots*) shared with the render device. The
//! render thread calls [`VideoPlayer::update`] with the time it is about to
//! present; the player picks the newest decoded frame due at that time and
//! converts it (on the GPU) into the one texture it registered for drawing.
//! The slot goes back to the decoder right after that conversion, so drawing
//! never holds up decoding. Pacing is driven by presentation timestamps, so a
//! video spanned or mirrored across several monitors is decoded once and
//! converted once per frame.

mod mf;

use crate::Result;
use std::collections::VecDeque;
use std::path::Path;
use std::sync::{Arc, Condvar, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};
use walrus_core::SizeU;
use walrus_render::interop::{SharedFence, VideoInterop};
use walrus_render::video::{FrameConverter, FrameFormat};
use walrus_render::{Gpu, SampleFlags, TextureKey, TextureStore};

/// Number of shared frame textures: up to [`DECODE_AHEAD`] wait in the queue
/// and one is being written (or converted).
pub const SLOTS: usize = DECODE_AHEAD + 1;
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
    /// How decoded frames are handed to the renderer.
    pub format: FrameFormat,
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
    /// Slot the render thread is converting; the decoder must not take it.
    converting: Option<usize>,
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
    key: TextureKey,
    converter: FrameConverter,
    device: wgpu::Device,
    queue: wgpu::Queue,
    interop: VideoInterop,
    ready_fence: SharedFence,
    release_fence: SharedFence,
    release_value: u64,
    clock: Option<Clock>,
    paused_media: Option<Duration>,
    /// The frame in the target texture.
    current: Option<Frame>,
    info: VideoInfo,
}

impl VideoPlayer {
    /// Opens `path`, creates the shared frame textures and the texture frames
    /// are converted into, registers the latter in `textures` under `key`, and
    /// starts decoding (looping).
    ///
    /// `wake` is called from the decode thread whenever a new frame becomes
    /// available, so the render scheduler can sleep in between.
    pub fn open(
        path: &Path,
        gpu: &Gpu,
        interop: &VideoInterop,
        textures: &mut TextureStore,
        key: TextureKey,
        wake: impl Fn() + Send + Sync + 'static,
    ) -> Result<Self> {
        let ready_fence = interop.create_shared_fence()?;
        let release_fence = interop.create_shared_fence()?;
        let nv12 = gpu.device.features().contains(wgpu::Features::TEXTURE_FORMAT_NV12);
        let decoder = mf::Decoder::open(path, interop.adapter_luid(), &ready_fence, &release_fence, nv12)?;
        let info = decoder.info().clone();

        let slot_size = FrameConverter::slot_size(info.size, info.format);
        let slots = (0..SLOTS)
            .map(|i| {
                // SAFETY: the decoder created this handle for a 2D texture of
                // `slot_size` and the slot format on the same adapter, with
                // shader-resource binding.
                unsafe { interop.import_texture(gpu, decoder.slot_handle(i), slot_size, info.format.slot_format(), "video slot") }
            })
            .collect::<std::result::Result<Vec<_>, _>>();
        decoder.close_slot_handles();
        let slots = slots?;
        let converter = FrameConverter::new(&gpu.device, &slots, info.size, info.format);
        textures.insert_texture(&gpu.device, key, converter.target().clone(), None, SampleFlags { decode_srgb: true, force_opaque: true });

        let shared = Arc::new(Shared { state: Mutex::new(State::default()), cond: Condvar::new(), wake: Box::new(wake) });
        let thread_shared = shared.clone();
        let thread = std::thread::Builder::new()
            .name("walrus-video".into())
            .spawn(move || decoder.run(thread_shared))
            .map_err(|e| crate::MediaError::Video(format!("could not start decode thread: {e}")))?;
        tracing::info!(
            "video {}: {}x{}, {:?} fps, {:?}, hardware decode: {}, {:?}",
            path.display(),
            info.size.width,
            info.size.height,
            info.frame_rate,
            info.duration,
            info.hardware,
            info.format
        );
        Ok(Self {
            shared,
            thread: Some(thread),
            key,
            converter,
            device: gpu.device.clone(),
            queue: gpu.queue.clone(),
            interop: interop.clone(),
            ready_fence,
            release_fence,
            release_value: 0,
            clock: None,
            paused_media: None,
            current: None,
            info,
        })
    }

    pub fn info(&self) -> &VideoInfo {
        &self.info
    }

    /// The texture the current frame is drawn from.
    pub fn texture_key(&self) -> TextureKey {
        self.key
    }

    /// Error reported by the decode thread, if it stopped.
    pub fn error(&self) -> Option<String> {
        self.shared.state.lock().unwrap().error.clone()
    }

    /// Picks the frame due at `now` and, if it is new, converts it into the
    /// player's texture (submitting GPU work, ordered before anything
    /// submitted after this call). Returns the texture key, or `None` until
    /// the first frame is decoded.
    pub fn update(&mut self, now: Instant) -> Option<TextureKey> {
        if self.paused_media.is_none()
            && let Some(f) = self.take_due_frame(now)
        {
            self.convert(f);
        }
        self.current_key()
    }

    /// Pops the newest frame due at `now`, reserving its slot.
    fn take_due_frame(&mut self, now: Instant) -> Option<Frame> {
        let mut st = self.shared.state.lock().unwrap();
        if self.clock.is_none()
            && let Some(first) = st.queue.front()
        {
            self.clock = Some(Clock { anchor: now, media: first.pts });
        }
        let media_now = self.clock?.media_at(now);
        let mut newest = None;
        while st.queue.front().is_some_and(|f| f.pts <= media_now) {
            newest = st.queue.pop_front();
        }
        let f = newest?;
        if media_now.saturating_sub(f.pts) > MAX_LAG {
            // Fell behind (machine busy, decoder starved): re-anchor instead
            // of rushing through frames.
            self.clock = Some(Clock { anchor: now, media: f.pts });
        }
        // Frames skipped above were never read, so their slots are free again.
        st.converting = Some(f.slot);
        self.shared.cond.notify_all();
        Some(f)
    }

    /// Converts `f` into the target and hands its slot back to the decoder
    /// once the GPU has read it.
    fn convert(&mut self, f: Frame) {
        let mut encoder = self.device.create_command_encoder(&wgpu::CommandEncoderDescriptor { label: Some("video frame") });
        self.converter.encode(&mut encoder, f.slot);
        self.interop.queue_wait(&self.ready_fence, f.ready);
        self.queue.submit([encoder.finish()]);
        self.release_value += 1;
        self.interop.queue_signal(&self.release_fence, self.release_value);
        let mut st = self.shared.state.lock().unwrap();
        st.slot_release[f.slot] = self.release_value;
        st.converting = None;
        self.shared.cond.notify_all();
        self.current = Some(f);
    }

    /// The texture holding the current frame, once there is one.
    pub fn current_key(&self) -> Option<TextureKey> {
        self.current.map(|_| self.key)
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
                    if st.converting != Some(s) && !st.queue.iter().any(|f| f.slot == s) {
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
