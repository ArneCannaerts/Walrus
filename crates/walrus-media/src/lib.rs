//! Turning files into GPU textures efficiently.
//!
//! * [`image`]: decode PNG/JPEG/WebP/GIF/BMP, downscale to the largest size any
//!   output needs, premultiply in linear light.
//! * [`animated`]: every frame of a GIF/APNG/WebP animation plus its timing.
//! * [`video`]: hardware-decoded video through Media Foundation, delivered to
//!   the renderer as shared GPU textures (no CPU copies).

pub mod animated;
pub mod image;
#[cfg(windows)]
pub mod video;

#[derive(Debug, thiserror::Error)]
pub enum MediaError {
    #[error("could not read {path}: {source}")]
    Io { path: String, source: std::io::Error },
    #[error("could not decode {path}: {source}")]
    Decode { path: String, source: ::image::ImageError },
    #[error("{0} has no frames")]
    NoFrames(String),
    #[error("resize failed: {0}")]
    Resize(String),
    #[error("video: {0}")]
    Video(String),
    #[cfg(windows)]
    #[error("Windows media call failed: {0}")]
    Windows(#[from] windows::core::Error),
    #[cfg(windows)]
    #[error(transparent)]
    Interop(#[from] walrus_render::interop::InteropError),
}

pub type Result<T> = std::result::Result<T, MediaError>;
