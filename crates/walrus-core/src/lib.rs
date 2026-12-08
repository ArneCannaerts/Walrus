//! Shared primitives for Walrus.
//!
//! This crate has no IO and no platform code. Everything here is plain data and
//! pure functions so that every other crate (and the tests) can depend on it
//! cheaply.

pub mod anim;
pub mod color;
pub mod fit;
pub mod geom;
pub mod monitor;
pub mod span;

pub use anim::{Animatable, Easing, Keyframe, Lerp, NextChange, Repeat, Track, TrackError};
pub use color::Color;
pub use fit::{FitMode, FocalPoint, fit_source};
pub use geom::{Affine2, RectF, RectI, SizeU};
pub use monitor::{MonitorId, MonitorInfo, Rotation, match_monitors};
pub use span::{SpanLayout, SpanMember, SpanPlacement};
