//! The Walrus render engine.
//!
//! Receives immutable [`FrameSnapshot`]s and draws them into per-output
//! surfaces (or offscreen textures for tests and previews). It knows nothing
//! about Windows windows, scenes or widgets.
//!
//! Colour pipeline: linear light, premultiplied alpha, sRGB render targets so
//! blending happens in linear space.

mod compositor;
mod glyphs;
mod gpu;
#[cfg(windows)]
pub mod interop;
pub mod offscreen;
#[cfg(windows)]
mod surface;
#[cfg(not(windows))]
#[path = "surface_portable.rs"]
mod surface;
mod textures;
pub mod video;

pub use compositor::Compositor;
pub use gpu::{AdapterId, AdapterOutputs, Gpu, GpuError, display_adapter, pick_display_adapter};
pub use surface::{AcquiredFrame, OutputSurface, PresentOutcome, present_frames};
pub use textures::{GpuImage, SampleFlags, TextureStore};
pub use walrus_scene::snapshot::{BlendMode, CacheKey, DrawItem, FrameSnapshot, GlyphRun, Quad, QuadSource, TextureKey, Wrap};
pub use walrus_text::TextEngine;

/// Format used for every output surface's render view.
pub const SURFACE_VIEW_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Bgra8UnormSrgb;
/// Format of isolated group layers (more precision for nested opacity).
pub const LAYER_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba16Float;
