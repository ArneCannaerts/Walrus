//! What a wallpaper *is*: pure data and pure functions.
//!
//! * [`document`]: the editable, versioned `scene.json` format, with
//!   [`migrate`] for older versions.
//! * [`compiled`]: the flattened runtime form the host loads from a binary
//!   cache.
//! * [`eval`]: compiled scene + time + view -> [`snapshot::FrameSnapshot`] and
//!   the time of the next change.
//! * [`command`]: edits with undo, shared by the studio, IPC and autosave.
//!
//! The render engine consumes snapshots only; it never reads scene state.

pub mod bind;
pub mod command;
pub mod compiled;
pub mod document;
pub mod eval;
pub mod migrate;
pub mod snapshot;

pub use compiled::CompiledScene;
pub use document::{AssetId, NodeId, SceneDocument};

/// Why a scene could not be loaded or edited.
#[derive(Debug, thiserror::Error)]
pub enum SceneError {
    #[error("scene file is not valid JSON or does not match the format: {0}")]
    Json(#[from] serde_json::Error),
    #[error("scene was saved by a newer Walrus (format {found}, this build reads up to {supported})")]
    TooNew { found: u32, supported: u32 },
    #[error("could not upgrade the scene from format {from}: {why}")]
    Migration { from: u32, why: String },
    #[error("invalid scene: {0}")]
    Invalid(String),
}
