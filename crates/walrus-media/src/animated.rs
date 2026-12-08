//! Animated images (GIF, APNG, animated WebP): decoded once into a list of
//! full frames plus their timing.
//!
//! Every frame becomes its own GPU texture, so playback costs no decoding.
//! To keep that affordable, frames are downscaled to the size the wallpaper
//! needs and the whole animation is held to a memory budget, shrinking the
//! frames further when a long animation would exceed it.

use crate::image::{premultiply_srgb, resize_rgba};
use crate::{MediaError, Result};
use ::image::codecs::gif::GifDecoder;
use ::image::codecs::png::PngDecoder;
use ::image::codecs::webp::WebPDecoder;
use ::image::{AnimationDecoder, Frames, ImageFormat, ImageReader};
use std::io::BufReader;
use std::path::Path;
use walrus_core::{NextChange, SizeU};

/// Frames shorter than this are shown for [`SHORT_FRAME_SUBSTITUTE`]
/// instead, as browsers do: many files store 0 or 10 ms and expect it.
const SHORT_FRAME: f64 = 0.011;
const SHORT_FRAME_SUBSTITUTE: f64 = 0.1;

/// Animations longer than this are cut (a safety limit for broken files).
const MAX_FRAMES: usize = 5000;

/// When each frame ends, on the animation's own clock. Loops forever.
#[derive(Clone, Debug, PartialEq)]
pub struct FrameTimeline {
    /// Cumulative end time of each frame, in seconds; strictly increasing.
    ends: Vec<f64>,
}

impl FrameTimeline {
    /// `delays` in seconds, one per frame (at least one).
    pub fn new(delays: &[f64]) -> Self {
        assert!(!delays.is_empty(), "an animation has at least one frame");
        let mut t = 0.0;
        let ends = delays
            .iter()
            .map(|d| {
                t += if d.is_finite() && *d >= SHORT_FRAME { *d } else { SHORT_FRAME_SUBSTITUTE };
                t
            })
            .collect();
        Self { ends }
    }

    pub fn frame_count(&self) -> usize {
        self.ends.len()
    }

    /// Length of one loop in seconds.
    pub fn duration(&self) -> f64 {
        self.ends[self.ends.len() - 1]
    }

    /// The frame shown at `t` and when the next one is due (same clock).
    pub fn frame_at(&self, t: f64) -> (usize, NextChange) {
        if self.ends.len() == 1 {
            return (0, NextChange::Never);
        }
        let t = t.max(0.0);
        let dur = self.duration();
        let cycle = (t / dur).floor();
        let local = t - cycle * dur;
        // The first frame whose end lies after `local`.
        let i = self.ends.partition_point(|end| *end <= local).min(self.ends.len() - 1);
        (i, NextChange::At(cycle * dur + self.ends[i]))
    }
}

/// A decoded animation, ready for upload.
#[derive(Clone, Debug)]
pub struct AnimatedImage {
    /// Size of every frame as stored (after downscaling).
    pub size: SizeU,
    /// Size of the file's frames.
    pub source_size: SizeU,
    /// RGBA8, sRGB-encoded, premultiplied in linear light (like [`crate::image::DecodedImage`]).
    pub frames: Vec<Vec<u8>>,
    pub timeline: FrameTimeline,
}

impl AnimatedImage {
    pub fn memory_bytes(&self) -> usize {
        self.frames.iter().map(Vec::len).sum()
    }
}

/// Decodes every frame of `path`. Frames larger than needed to cover `cover`
/// are downscaled, and the total is kept under `budget_bytes` by shrinking
/// further. A file with a single frame (or a still format) gives one frame.
pub fn load_animated(path: &Path, cover: Option<SizeU>, budget_bytes: usize) -> Result<AnimatedImage> {
    let name = path.display().to_string();
    let io = |source| MediaError::Io { path: name.clone(), source };
    let decode = |source| MediaError::Decode { path: name.clone(), source };
    let format = ImageReader::open(path).map_err(io)?.with_guessed_format().map_err(io)?.format();
    let reader = || std::fs::File::open(path).map(BufReader::new).map_err(io);

    let frames: Option<Frames<'_>> = match format {
        Some(ImageFormat::Gif) => Some(GifDecoder::new(reader()?).map_err(decode)?.into_frames()),
        Some(ImageFormat::Png) => {
            let d = PngDecoder::new(reader()?).map_err(decode)?;
            if d.is_apng().map_err(decode)? { Some(d.apng().map_err(decode)?.into_frames()) } else { None }
        }
        Some(ImageFormat::WebP) => {
            let d = WebPDecoder::new(reader()?).map_err(decode)?;
            if d.has_animation() { Some(d.into_frames()) } else { None }
        }
        _ => None,
    };
    let Some(frames) = frames else {
        // A still image: one frame that never changes.
        let still = crate::image::load_image(path, cover)?;
        return Ok(AnimatedImage {
            size: still.size,
            source_size: still.source_size,
            frames: vec![still.pixels],
            // A single frame never changes, whatever its delay.
            timeline: FrameTimeline::new(&[1.0]),
        });
    };

    let mut out = Collector::new(cover, budget_bytes);
    for frame in frames.take(MAX_FRAMES) {
        let frame = frame.map_err(decode)?;
        let (num, den) = frame.delay().numer_denom_ms();
        let delay = num as f64 / den.max(1) as f64 / 1000.0;
        let (left, top) = (frame.left(), frame.top());
        out.push(frame.into_buffer(), left, top, delay)?;
    }
    let anim = out.finish().ok_or_else(|| MediaError::NoFrames(name.clone()))?;
    tracing::debug!(
        "decoded {name}: {} frames, {}x{} -> {}x{}, {:.1} s, {} MB",
        anim.frames.len(),
        anim.source_size.width,
        anim.source_size.height,
        anim.size.width,
        anim.size.height,
        anim.timeline.duration(),
        anim.memory_bytes() >> 20
    );
    Ok(anim)
}

/// Accumulates frames at a size that fits the need and the budget.
struct Collector {
    cover: Option<SizeU>,
    budget: usize,
    /// The full-size canvas of the previous frame (straight alpha), for
    /// decoders that hand out partial frames.
    canvas: Option<::image::RgbaImage>,
    source_size: SizeU,
    size: SizeU,
    /// Straight-alpha frames at `size`; premultiplied at the end.
    frames: Vec<Vec<u8>>,
    delays: Vec<f64>,
}

impl Collector {
    fn new(cover: Option<SizeU>, budget: usize) -> Self {
        Self { cover, budget, canvas: None, source_size: SizeU::default(), size: SizeU::default(), frames: Vec::new(), delays: Vec::new() }
    }

    fn push(&mut self, buffer: ::image::RgbaImage, left: u32, top: u32, delay: f64) -> Result<()> {
        let full = match self.canvas.take() {
            None => {
                self.source_size = SizeU::new(buffer.width(), buffer.height());
                self.size = target_size(self.source_size, self.cover);
                buffer
            }
            Some(mut canvas) if (buffer.width(), buffer.height()) != (canvas.width(), canvas.height()) => {
                ::image::imageops::replace(&mut canvas, &buffer, left as i64, top as i64);
                canvas
            }
            Some(_) => buffer,
        };
        let frame = scale(full.as_raw(), self.source_size, self.size)?;
        self.canvas = Some(full);
        self.frames.push(frame);
        self.delays.push(delay);

        let bytes = self.frames.len() * self.size.width as usize * self.size.height as usize * 4;
        if bytes > self.budget {
            // Shrink everything so far (and every later frame) to fit, with
            // headroom so a long animation is not resized again every frame.
            let factor = ((self.budget as f64 / bytes as f64).sqrt() * 0.8).min(0.9);
            let smaller = SizeU::new(((self.size.width as f64 * factor) as u32).max(1), ((self.size.height as f64 * factor) as u32).max(1));
            tracing::debug!("animation over its memory budget; frames shrink to {}x{}", smaller.width, smaller.height);
            for f in &mut self.frames {
                *f = resize_rgba(f, self.size, smaller)?;
            }
            self.size = smaller;
        }
        Ok(())
    }

    fn finish(mut self) -> Option<AnimatedImage> {
        if self.frames.is_empty() {
            return None;
        }
        for f in &mut self.frames {
            premultiply_srgb(f);
        }
        Some(AnimatedImage {
            size: self.size,
            source_size: self.source_size,
            frames: self.frames,
            timeline: FrameTimeline::new(&self.delays),
        })
    }
}

/// The size to store frames at: the source size, or smaller if it is larger
/// than needed to cover `cover`.
fn target_size(source: SizeU, cover: Option<SizeU>) -> SizeU {
    let Some(c) = cover.filter(|c| !c.is_empty()) else { return source };
    let s = (c.width as f64 / source.width as f64).max(c.height as f64 / source.height as f64);
    if s >= 0.95 {
        return source;
    }
    SizeU::new(((source.width as f64 * s).ceil() as u32).max(1), ((source.height as f64 * s).ceil() as u32).max(1))
}

fn scale(pixels: &[u8], from: SizeU, to: SizeU) -> Result<Vec<u8>> {
    if from == to { Ok(pixels.to_vec()) } else { resize_rgba(pixels, from, to) }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ::image::codecs::gif::{GifEncoder, Repeat};
    use ::image::{Delay, Frame, Rgba, RgbaImage};

    #[test]
    fn timeline_loops_and_reports_the_next_frame() {
        let tl = FrameTimeline::new(&[0.1, 0.2, 0.0]); // the 0 ms frame shows for 100 ms
        assert!((tl.duration() - 0.4).abs() < 1e-12);
        assert_eq!(tl.frame_at(0.0).0, 0);
        assert_eq!(tl.frame_at(0.15).0, 1);
        assert_eq!(tl.frame_at(0.35).0, 2);
        let (i, next) = tl.frame_at(0.45);
        assert_eq!(i, 0);
        assert!(matches!(next, NextChange::At(t) if (t - 0.5).abs() < 1e-9));
        assert_eq!(FrameTimeline::new(&[0.5]).frame_at(3.0), (0, NextChange::Never));
    }

    fn write_gif(path: &Path, frames: usize, size: u32) {
        let file = std::fs::File::create(path).unwrap();
        let mut enc = GifEncoder::new(file);
        enc.set_repeat(Repeat::Infinite).unwrap();
        for i in 0..frames {
            let img = RgbaImage::from_pixel(size, size, Rgba([(i * 40) as u8, 0, 255 - (i * 40) as u8, 255]));
            enc.encode_frame(Frame::from_parts(img, 0, 0, Delay::from_numer_denom_ms(50, 1))).unwrap();
        }
    }

    #[test]
    fn decodes_gif_frames_with_timing_and_budget() {
        let dir = std::env::temp_dir().join(format!("walrus-anim-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("pulse.gif");
        write_gif(&path, 4, 64);

        let anim = load_animated(&path, None, usize::MAX).unwrap();
        assert_eq!(anim.frames.len(), 4);
        assert_eq!(anim.size, SizeU::new(64, 64));
        assert!((anim.timeline.duration() - 0.2).abs() < 1e-9);
        // Frame colours survive (GIF palettes are exact for flat colours).
        assert_eq!(&anim.frames[1][..4], &[40, 0, 215, 255]);

        // Downscaled to the need, then further to fit a tiny budget.
        assert_eq!(load_animated(&path, Some(SizeU::new(16, 16)), usize::MAX).unwrap().size, SizeU::new(16, 16));
        let small = load_animated(&path, None, 4 * 32 * 32 * 4).unwrap();
        assert!(small.memory_bytes() <= 4 * 32 * 32 * 4, "{} bytes", small.memory_bytes());
        assert_eq!(small.source_size, SizeU::new(64, 64));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
