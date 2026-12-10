//! The logic of the scene editor, without any window.
//!
//! * [`Editor`]: the document being edited, its undo history and selection,
//!   and every edit the studio offers (all of them go through
//!   [`walrus_scene::command::Command`], so each is one undo step);
//! * [`geometry`]: where nodes are on the canvas, for picking and gizmos;
//! * [`package`]: `.walrus` files, a zip of a scene folder;
//! * [`templates`]: starting points for a new scene.

pub mod editor;
pub mod geometry;
pub mod masks;
pub mod package;
pub mod schema;
pub mod templates;

pub use editor::{AssetKind, DropTarget, Editor, Row, asset_kind, copy_asset, rows};
pub use geometry::{Estimate, Layout, Sizes};
