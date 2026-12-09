//! Widgets: turning the world (time, CPU, memory, network, weather) into
//! values that scene bindings read, and building widget designs such as
//! clocks out of ordinary scene nodes.
//!
//! * [`time`]: the clock provider, computed when read.
//! * [`weather`]: Open-Meteo parsing and the WMO code table.
//! * [`runtime`]: [`Providers`], which shares one running instance among
//!   every scene that reads it, samples only while someone looks, and tells
//!   the host when a new sample arrived.
//! * [`scene`]: [`SceneInputs`], a compiled scene's inputs bound to providers.
//! * [`designs`]: clock and widget designs.
//!
//! The renderer knows none of this: a scene asks its host for the value of
//! input *n*; the host asks [`Providers`].

pub mod designs;
pub mod pollers;
pub mod runtime;
pub mod scene;
pub mod time;
pub mod weather;

pub use runtime::{InputId, Notify, Providers, SourceId};
pub use scene::{Preview, SceneInputs};
pub use walrus_scene::bind::Value;

use std::time::Duration;

/// A value and when it next differs by itself.
#[derive(Clone, Debug, PartialEq)]
pub struct Reading {
    pub value: Value,
    pub change: Change,
}

/// When a reading next changes without a new sample arriving.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Change {
    /// Only a new sample changes it (the provider wakes the host).
    Never,
    /// After this long (a clock knows its next tick).
    After(Duration),
    /// Every frame (a smooth second hand).
    Continuous,
}
