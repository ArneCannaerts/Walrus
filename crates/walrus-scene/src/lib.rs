//! What a wallpaper *is*: pure data and pure functions.
//!
//! The render engine consumes [`snapshot::FrameSnapshot`]s produced here; it
//! never reads scene state directly.

pub mod snapshot;
