//! Animatable values: constants or keyframe tracks, plus the question the
//! frame scheduler asks of every one of them: "when do you next change?".
//!
//! Evaluation is a pure function of time, so it is cheap to test and the
//! scheduler can sleep until the earliest change instead of polling.
//!
//! Times are seconds (`f64`) on the scene clock.

use crate::Color;
use glam::Vec2;
use serde::de::Error as _;
use serde::{Deserialize, Deserializer, Serialize, Serializer};

/// Linear interpolation between two values.
pub trait Lerp: Copy + PartialEq {
    fn lerp(a: Self, b: Self, t: f32) -> Self;
}

impl Lerp for f32 {
    fn lerp(a: f32, b: f32, t: f32) -> f32 {
        a + (b - a) * t
    }
}

impl Lerp for Vec2 {
    fn lerp(a: Vec2, b: Vec2, t: f32) -> Vec2 {
        a.lerp(b, t)
    }
}

impl Lerp for Color {
    /// Interpolates in linear light with straight alpha.
    fn lerp(a: Color, b: Color, t: f32) -> Color {
        a.lerp(b, t)
    }
}

/// When a value next changes, as seen from a given time.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum NextChange {
    /// It never changes again.
    Never,
    /// It stays as it is until this time, then changes.
    At(f64),
    /// It is changing right now; draw every frame.
    Continuous,
}

impl NextChange {
    /// The sooner of the two.
    pub fn min(self, other: NextChange) -> NextChange {
        use NextChange::*;
        match (self, other) {
            (Continuous, _) | (_, Continuous) => Continuous,
            (Never, x) | (x, Never) => x,
            (At(a), At(b)) => At(a.min(b)),
        }
    }

    /// Converts a time on a local clock (`local = (global - offset) * rate`)
    /// back to the global clock. `rate` must be positive.
    pub fn from_local(self, offset: f64, rate: f64) -> NextChange {
        match self {
            NextChange::At(t) => NextChange::At(offset + t / rate),
            other => other,
        }
    }
}

/// How a keyframe segment moves from its value to the next keyframe's value.
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Easing {
    #[default]
    Linear,
    /// Keep this value until the next keyframe, then jump.
    Hold,
    /// CSS `ease-in`.
    EaseIn,
    /// CSS `ease-out`.
    EaseOut,
    /// CSS `ease-in-out`.
    EaseInOut,
    /// CSS `cubic-bezier(x1, y1, x2, y2)`; x1 and x2 must lie in 0..=1.
    CubicBezier([f32; 4]),
}

impl Easing {
    /// Maps segment progress `u` (0..1) to interpolation weight.
    pub fn apply(self, u: f32) -> f32 {
        let u = u.clamp(0.0, 1.0);
        match self {
            Easing::Linear => u,
            Easing::Hold => 0.0,
            Easing::EaseIn => cubic_bezier(0.42, 0.0, 1.0, 1.0, u),
            Easing::EaseOut => cubic_bezier(0.0, 0.0, 0.58, 1.0, u),
            Easing::EaseInOut => cubic_bezier(0.42, 0.0, 0.58, 1.0, u),
            Easing::CubicBezier([x1, y1, x2, y2]) => cubic_bezier(x1, y1, x2, y2, u),
        }
    }

    fn is_valid(self) -> bool {
        match self {
            Easing::CubicBezier(p) => p.iter().all(|v| v.is_finite()) && (0.0..=1.0).contains(&p[0]) && (0.0..=1.0).contains(&p[2]),
            _ => true,
        }
    }
}

/// Solves the CSS cubic Bézier timing function for `x` and returns `y`.
fn cubic_bezier(x1: f32, y1: f32, x2: f32, y2: f32, x: f32) -> f32 {
    // B(s) = 3(1-s)^2 s p1 + 3(1-s) s^2 p2 + s^3, written as a*s^3 + b*s^2 + c*s.
    let coeffs = |p1: f32, p2: f32| {
        let c = 3.0 * p1;
        let b = 3.0 * (p2 - p1) - c;
        (1.0 - c - b, b, c)
    };
    let (ax, bx, cx) = coeffs(x1, x2);
    let (ay, by, cy) = coeffs(y1, y2);
    let sample = |a: f32, b: f32, c: f32, s: f32| ((a * s + b) * s + c) * s;

    // Newton's method from s = x, falling back to bisection (x(s) is monotonic
    // because x1, x2 are in 0..=1).
    let mut s = x;
    for _ in 0..8 {
        let err = sample(ax, bx, cx, s) - x;
        if err.abs() < 1e-6 {
            return sample(ay, by, cy, s);
        }
        let d = (3.0 * ax * s + 2.0 * bx) * s + cx;
        if d.abs() < 1e-6 {
            break;
        }
        s -= err / d;
    }
    let (mut lo, mut hi) = (0.0f32, 1.0f32);
    s = x;
    for _ in 0..32 {
        let v = sample(ax, bx, cx, s);
        if (v - x).abs() < 1e-6 {
            break;
        }
        if v < x {
            lo = s
        } else {
            hi = s
        }
        s = (lo + hi) * 0.5;
    }
    sample(ay, by, cy, s)
}

/// What a track does after its last keyframe.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Repeat {
    /// Hold the last value.
    #[default]
    None,
    /// Start again from the first keyframe.
    Loop,
    /// Play backwards to the first keyframe, then forwards again.
    PingPong,
}

/// One keyframe. Its `easing` shapes the segment that starts here.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Keyframe<T> {
    /// Seconds on the scene clock.
    pub time: f64,
    pub value: T,
    #[serde(default, skip_serializing_if = "is_default")]
    pub easing: Easing,
}

fn is_default<T: Default + PartialEq>(v: &T) -> bool {
    *v == T::default()
}

/// Why a keyframe track was rejected.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TrackError {
    Empty,
    NotFinite,
    NotSorted,
    BadEasing,
}

impl std::fmt::Display for TrackError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            TrackError::Empty => "a keyframe track needs at least one keyframe",
            TrackError::NotFinite => "keyframe times must be finite numbers",
            TrackError::NotSorted => "keyframe times must strictly increase",
            TrackError::BadEasing => "cubic_bezier x values must be between 0 and 1",
        })
    }
}

impl std::error::Error for TrackError {}

/// A validated keyframe track: at least one keyframe, strictly increasing,
/// finite times.
#[derive(Clone, Debug, PartialEq)]
pub struct Track<T> {
    keys: Vec<Keyframe<T>>,
    repeat: Repeat,
}

impl<T: Lerp> Track<T> {
    pub fn new(keys: Vec<Keyframe<T>>, repeat: Repeat) -> Result<Self, TrackError> {
        if keys.is_empty() {
            return Err(TrackError::Empty);
        }
        if keys.iter().any(|k| !k.time.is_finite()) {
            return Err(TrackError::NotFinite);
        }
        if keys.windows(2).any(|w| w[1].time <= w[0].time) {
            return Err(TrackError::NotSorted);
        }
        if keys.iter().any(|k| !k.easing.is_valid()) {
            return Err(TrackError::BadEasing);
        }
        Ok(Self { keys, repeat })
    }

    pub fn keys(&self) -> &[Keyframe<T>] {
        &self.keys
    }

    pub fn repeat(&self) -> Repeat {
        self.repeat
    }

    fn start(&self) -> f64 {
        self.keys[0].time
    }

    fn period(&self) -> f64 {
        self.keys[self.keys.len() - 1].time - self.start()
    }

    fn repeats(&self) -> bool {
        self.repeat != Repeat::None && self.period() > 0.0
    }

    /// Whether the value never changes.
    pub fn is_constant(&self) -> bool {
        self.keys.iter().all(|k| k.value == self.keys[0].value)
    }

    /// Maps scene time to a time inside the first period (identity for
    /// non-repeating tracks), plus whether that time runs backwards.
    fn local(&self, t: f64) -> (f64, bool) {
        let start = self.start();
        if !self.repeats() || t <= start {
            return (t, false);
        }
        let p = self.period();
        match self.repeat {
            Repeat::Loop => (start + (t - start).rem_euclid(p), false),
            Repeat::PingPong => {
                let c = (t - start).rem_euclid(2.0 * p);
                if c < p { (start + c, false) } else { (start + 2.0 * p - c, true) }
            }
            Repeat::None => unreachable!(),
        }
    }

    /// Index of the keyframe whose segment contains local time `t`
    /// (`keys[i].time <= t < keys[i + 1].time`); `None` before the first key.
    fn segment(&self, t: f64) -> Option<usize> {
        let i = self.keys.partition_point(|k| k.time <= t);
        i.checked_sub(1)
    }

    pub fn value_at(&self, t: f64) -> T {
        let (t, _) = self.local(t);
        let Some(i) = self.segment(t) else { return self.keys[0].value };
        let a = &self.keys[i];
        let Some(b) = self.keys.get(i + 1) else { return a.value };
        let u = ((t - a.time) / (b.time - a.time)) as f32;
        T::lerp(a.value, b.value, a.easing.apply(u))
    }

    /// Whether segment `i` (from key `i` to key `i + 1`) interpolates between
    /// two different values.
    fn moves(&self, i: usize) -> bool {
        self.keys.get(i + 1).is_some_and(|b| self.keys[i].easing != Easing::Hold && self.keys[i].value != b.value)
    }

    /// Whether the value jumps at the end of segment `i` (a hold into a different value).
    fn jumps_at_end(&self, i: usize) -> bool {
        self.keys.get(i + 1).is_some_and(|b| self.keys[i].easing == Easing::Hold && self.keys[i].value != b.value)
    }

    /// The first time after local `t` (playing forwards, within one pass over
    /// the keys) at which the value changes, or `None`.
    fn next_forward(&self, t: f64) -> Option<NextChange> {
        let first = match self.segment(t) {
            None => {
                // Before the first key the value is held at keys[0].
                return (0..self.keys.len()).find_map(|i| self.change_in_segment(i, None));
            }
            Some(i) => i,
        };
        if self.moves(first) {
            return Some(NextChange::Continuous);
        }
        (first..self.keys.len()).find_map(|i| self.change_in_segment(i, Some(first)))
    }

    /// Change found when scanning segment `i`; `current` is the segment the
    /// scan started in (whose start time is already in the past).
    fn change_in_segment(&self, i: usize, current: Option<usize>) -> Option<NextChange> {
        if self.moves(i) && current != Some(i) {
            return Some(NextChange::At(self.keys[i].time));
        }
        if self.jumps_at_end(i) {
            return Some(NextChange::At(self.keys[i + 1].time));
        }
        None
    }

    /// Like `next_forward`, playing backwards (the return half of ping-pong).
    fn next_backward(&self, t: f64) -> Option<NextChange> {
        // Playing backwards, segment i spans (keys[i].time, keys[i+1].time]
        // and is traversed from its end to its start.
        let i = self.keys.partition_point(|k| k.time < t).checked_sub(1)?;
        if self.moves(i) {
            return Some(NextChange::Continuous);
        }
        (0..=i).rev().find_map(|j| {
            if self.moves(j) && j != i {
                Some(NextChange::At(self.keys[j + 1].time))
            } else if self.jumps_at_end(j) {
                // Backwards, a hold segment shows keys[j] once we pass
                // keys[j + 1].time, so the jump happens at that time.
                Some(NextChange::At(self.keys[j + 1].time))
            } else {
                None
            }
        })
    }

    /// When the value next changes after scene time `t`.
    pub fn next_change(&self, t: f64) -> NextChange {
        if self.is_constant() {
            return NextChange::Never;
        }
        if !self.repeats() || t < self.start() {
            if let Some(c) = self.next_forward(t) {
                return c;
            }
            if !self.repeats() {
                return NextChange::Never;
            }
            // Before the start of a repeating track with no change in the
            // first pass: impossible for a non-constant track, but be safe.
            return NextChange::At(self.start() + self.period());
        }

        // Repeating: find the change in the rest of this pass, else at the
        // next wrap (Loop jumps from the last to the first value there;
        // PingPong turns around) or within the next pass.
        let start = self.start();
        let p = self.period();
        let (local, backwards) = self.local(t);
        let pass_offset = t - if backwards { start + 2.0 * p - local } else { local };
        // Convert a local time on the current pass back to scene time.
        let to_scene = |lt: f64, back: bool| if back { pass_offset + (start + 2.0 * p - lt) } else { pass_offset + lt };

        let in_pass = if backwards { self.next_backward(local) } else { self.next_forward(local) };
        match in_pass {
            Some(NextChange::At(lt)) => return NextChange::At(to_scene(lt, backwards)),
            Some(c) => return c,
            None => {}
        }
        let pass_end = to_scene(if backwards { start } else { start + p }, backwards);
        match self.repeat {
            Repeat::Loop => {
                if self.keys[0].value != self.keys[self.keys.len() - 1].value {
                    return NextChange::At(pass_end);
                }
                // Same value across the wrap: the first change of the next pass.
                match self.next_forward(start) {
                    Some(NextChange::At(lt)) => NextChange::At(pass_end + (lt - start)),
                    Some(_) => NextChange::At(pass_end),
                    None => NextChange::Never,
                }
            }
            Repeat::PingPong => {
                // The direction flips at pass_end; the next pass starts at
                // the end we just reached.
                let (next_local, next_back) = if backwards { (start, false) } else { (start + p, true) };
                let next = if next_back { self.next_backward(next_local) } else { self.next_forward(next_local) };
                match next {
                    Some(NextChange::At(lt)) => {
                        let dt = if next_back { next_local - lt } else { lt - next_local };
                        NextChange::At(pass_end + dt)
                    }
                    Some(_) => NextChange::At(pass_end),
                    None => NextChange::Never,
                }
            }
            Repeat::None => unreachable!(),
        }
    }

    /// Largest value of `f(value)` over all keyframes (for interpolated
    /// values between keys, `f` must be convex, as `abs` and lengths are).
    pub fn max_by(&self, f: impl Fn(T) -> f32) -> f32 {
        self.keys.iter().map(|k| f(k.value)).fold(f32::MIN, f32::max)
    }
}

/// A property that is either a constant or a keyframe track.
///
/// In JSON a constant is written as the bare value (`0.5`, `[10, 20]`,
/// `"#ff0000"`) and a track as `{"keyframes": [...], "repeat": "loop"}`.
#[derive(Clone, Debug, PartialEq)]
pub enum Animatable<T> {
    Constant(T),
    Keyframes(Track<T>),
}

impl<T: Lerp + Default> Default for Animatable<T> {
    fn default() -> Self {
        Animatable::Constant(T::default())
    }
}

impl<T: Lerp> From<T> for Animatable<T> {
    fn from(v: T) -> Self {
        Animatable::Constant(v)
    }
}

impl<T: Lerp> Animatable<T> {
    pub fn value_at(&self, t: f64) -> T {
        match self {
            Animatable::Constant(v) => *v,
            Animatable::Keyframes(track) => track.value_at(t),
        }
    }

    pub fn next_change(&self, t: f64) -> NextChange {
        match self {
            Animatable::Constant(_) => NextChange::Never,
            Animatable::Keyframes(track) => track.next_change(t),
        }
    }

    pub fn is_constant(&self) -> bool {
        match self {
            Animatable::Constant(_) => true,
            Animatable::Keyframes(track) => track.is_constant(),
        }
    }

    /// Largest `f(value)` the property can take (see [`Track::max_by`]).
    pub fn max_by(&self, f: impl Fn(T) -> f32) -> f32 {
        match self {
            Animatable::Constant(v) => f(*v),
            Animatable::Keyframes(track) => track.max_by(f),
        }
    }

    /// Applies `f` to every value (for example a unit conversion). `f` should
    /// be linear, so interpolating the mapped values equals mapping the
    /// interpolated value.
    pub fn map<U: Lerp>(&self, f: impl Fn(T) -> U) -> Animatable<U> {
        match self {
            Animatable::Constant(v) => Animatable::Constant(f(*v)),
            Animatable::Keyframes(track) => Animatable::Keyframes(Track {
                keys: track.keys.iter().map(|k| Keyframe { time: k.time, value: f(k.value), easing: k.easing }).collect(),
                repeat: track.repeat,
            }),
        }
    }

    /// Whether the constant value (if constant) equals `v`; used to skip
    /// default values when writing files.
    pub fn is_constant_value(&self, v: T) -> bool {
        matches!(self, Animatable::Constant(c) if *c == v)
    }
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct TrackRepr<T> {
    keyframes: Vec<Keyframe<T>>,
    #[serde(default, skip_serializing_if = "is_default")]
    repeat: Repeat,
}

/// Human-readable form: bare value or `{ "keyframes": ... }`.
#[derive(Deserialize)]
#[serde(untagged, expecting = "a value, or an object with \"keyframes\" (and optionally \"repeat\")")]
enum TextRepr<T> {
    Keyframes(TrackRepr<T>),
    Constant(T),
}

/// Binary form. postcard is not self-describing, so no untagged enums and
/// no skipped fields.
#[derive(Serialize, Deserialize)]
enum BinRepr<T> {
    Constant(T),
    Keyframes(Vec<(f64, T, Easing)>, Repeat),
}

impl<T: Lerp + Serialize> Serialize for Animatable<T> {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        let track = |t: &Track<T>| TrackRepr { keyframes: t.keys.clone(), repeat: t.repeat };
        match (self, s.is_human_readable()) {
            (Animatable::Constant(v), true) => v.serialize(s),
            (Animatable::Keyframes(t), true) => track(t).serialize(s),
            (Animatable::Constant(v), false) => BinRepr::Constant(*v).serialize(s),
            (Animatable::Keyframes(t), false) => {
                BinRepr::Keyframes(t.keys.iter().map(|k| (k.time, k.value, k.easing)).collect(), t.repeat).serialize(s)
            }
        }
    }
}

impl<'de, T: Lerp + Deserialize<'de>> Deserialize<'de> for Animatable<T> {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let (constant, track) = if d.is_human_readable() {
            match TextRepr::deserialize(d)? {
                TextRepr::Constant(v) => (Some(v), None),
                TextRepr::Keyframes(t) => (None, Some(t)),
            }
        } else {
            match BinRepr::deserialize(d)? {
                BinRepr::Constant(v) => (Some(v), None),
                BinRepr::Keyframes(keys, repeat) => {
                    let keyframes = keys.into_iter().map(|(time, value, easing)| Keyframe { time, value, easing }).collect();
                    (None, Some(TrackRepr { keyframes, repeat }))
                }
            }
        };
        match (constant, track) {
            (Some(v), _) => Ok(Animatable::Constant(v)),
            (None, Some(t)) => Track::new(t.keyframes, t.repeat).map(Animatable::Keyframes).map_err(D::Error::custom),
            (None, None) => unreachable!(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key(time: f64, value: f32) -> Keyframe<f32> {
        Keyframe { time, value, easing: Easing::Linear }
    }

    fn hold(time: f64, value: f32) -> Keyframe<f32> {
        Keyframe { time, value, easing: Easing::Hold }
    }

    fn track(keys: Vec<Keyframe<f32>>, repeat: Repeat) -> Track<f32> {
        Track::new(keys, repeat).unwrap()
    }

    #[test]
    fn rejects_bad_tracks() {
        assert_eq!(Track::<f32>::new(vec![], Repeat::None), Err(TrackError::Empty));
        assert_eq!(Track::new(vec![key(1.0, 0.0), key(1.0, 1.0)], Repeat::None), Err(TrackError::NotSorted));
        assert_eq!(Track::new(vec![key(f64::NAN, 0.0)], Repeat::None), Err(TrackError::NotFinite));
        let bad = Keyframe { time: 0.0, value: 0.0, easing: Easing::CubicBezier([1.5, 0.0, 0.5, 1.0]) };
        assert_eq!(Track::new(vec![bad], Repeat::None), Err(TrackError::BadEasing));
    }

    #[test]
    fn linear_interpolation_and_clamping() {
        let t = track(vec![key(1.0, 10.0), key(3.0, 20.0)], Repeat::None);
        assert_eq!(t.value_at(0.0), 10.0);
        assert_eq!(t.value_at(1.0), 10.0);
        assert_eq!(t.value_at(2.0), 15.0);
        assert_eq!(t.value_at(3.0), 20.0);
        assert_eq!(t.value_at(99.0), 20.0);
    }

    #[test]
    fn easing_curves_hit_their_ends_and_bend_the_right_way() {
        for e in [Easing::Linear, Easing::EaseIn, Easing::EaseOut, Easing::EaseInOut, Easing::CubicBezier([0.1, 0.7, 0.9, 0.2])] {
            assert!((e.apply(0.0)).abs() < 1e-4, "{e:?}");
            assert!((e.apply(1.0) - 1.0).abs() < 1e-4, "{e:?}");
        }
        assert!(Easing::EaseIn.apply(0.5) < 0.5);
        assert!(Easing::EaseOut.apply(0.5) > 0.5);
        assert!((Easing::EaseInOut.apply(0.5) - 0.5).abs() < 1e-3);
        // CSS reference value: ease-in-out at x = 0.25 is about 0.129.
        assert!((Easing::EaseInOut.apply(0.25) - 0.1291).abs() < 2e-3);
        assert_eq!(Easing::Hold.apply(0.9), 0.0);
    }

    #[test]
    fn loop_and_ping_pong_values() {
        let l = track(vec![key(0.0, 0.0), key(2.0, 2.0)], Repeat::Loop);
        assert_eq!(l.value_at(3.0), 1.0);
        assert_eq!(l.value_at(4.5), 0.5);
        let p = track(vec![key(0.0, 0.0), key(2.0, 2.0)], Repeat::PingPong);
        assert_eq!(p.value_at(3.0), 1.0);
        assert_eq!(p.value_at(3.5), 0.5);
        assert_eq!(p.value_at(4.5), 0.5);
    }

    #[test]
    fn next_change_for_non_repeating_tracks() {
        let t = track(vec![key(1.0, 0.0), key(2.0, 1.0), hold(3.0, 1.0), hold(5.0, 1.0), key(6.0, 4.0)], Repeat::None);
        assert_eq!(t.next_change(0.0), NextChange::At(1.0));
        assert_eq!(t.next_change(1.5), NextChange::Continuous);
        // 2..3 holds 1.0 (linear but equal values), 3..5 hold 1.0, 5..6 hold
        // into 4.0: the jump happens at 6.
        assert_eq!(t.next_change(2.5), NextChange::At(6.0));
        assert_eq!(t.next_change(6.0), NextChange::Never);
        assert_eq!(track(vec![key(0.0, 3.0), key(1.0, 3.0)], Repeat::Loop).next_change(0.5), NextChange::Never);
    }

    #[test]
    fn next_change_for_loops() {
        // Blink: on for 1 s, off for 1 s.
        let blink = track(vec![hold(0.0, 1.0), hold(1.0, 0.0), hold(2.0, 1.0)], Repeat::Loop);
        assert_eq!(blink.next_change(0.25), NextChange::At(1.0));
        assert_eq!(blink.next_change(1.25), NextChange::At(2.0));
        // Last value equals the first, so the wrap at 2 is no change; next is 3.
        assert_eq!(blink.next_change(2.25), NextChange::At(3.0));
        assert_eq!(blink.next_change(10.5), NextChange::At(11.0));
        // Sawtooth: moves, then jumps back at the wrap.
        let saw = track(vec![key(0.0, 0.0), key(1.0, 1.0), hold(1.5, 1.0), hold(2.0, 1.0)], Repeat::Loop);
        assert_eq!(saw.next_change(0.5), NextChange::Continuous);
        assert_eq!(saw.next_change(1.25), NextChange::At(2.0));
        assert_eq!(saw.next_change(3.25), NextChange::At(4.0));
    }

    #[test]
    fn next_change_for_ping_pong() {
        // Rest for 1 s at each end, move for 1 s in between.
        let t = track(vec![key(0.0, 0.0), hold(1.0, 1.0), key(2.0, 1.0)], Repeat::PingPong);
        // Segment 0..1 moves; 1..2 keeps the same value.
        assert_eq!(t.next_change(0.5), NextChange::Continuous);
        // Forward pass rests 1..2, turns at 2, backward rests 2..3 (local 2..1),
        // then moves from 3 (local 1 back to 0).
        assert_eq!(t.next_change(1.5), NextChange::At(3.0));
        assert_eq!(t.next_change(2.5), NextChange::At(3.0));
        assert_eq!(t.next_change(3.5), NextChange::Continuous);
        // At 4 the direction flips at local 0 and moves again immediately.
        assert_eq!(t.next_change(4.0), NextChange::Continuous);
    }

    #[test]
    fn next_change_min_and_local_clock() {
        use NextChange::*;
        assert_eq!(Never.min(At(2.0)), At(2.0));
        assert_eq!(At(3.0).min(At(2.0)), At(2.0));
        assert_eq!(At(3.0).min(Continuous), Continuous);
        assert_eq!(At(4.0).from_local(10.0, 2.0), At(12.0));
    }

    #[test]
    fn text_and_binary_forms() {
        let c: Animatable<f32> = serde_json::from_str("0.5").unwrap();
        assert_eq!(c, Animatable::Constant(0.5));
        let text = r#"{"keyframes":[{"time":0.0,"value":0.0},{"time":1.0,"value":1.0,"easing":"hold"}],"repeat":"loop"}"#;
        let k: Animatable<f32> = serde_json::from_str(text).unwrap();
        assert!(matches!(k, Animatable::Keyframes(ref t) if t.repeat() == Repeat::Loop && t.keys().len() == 2));
        assert_eq!(serde_json::to_string(&k).unwrap(), text);
        let bin = postcard::to_stdvec(&k).unwrap();
        assert_eq!(postcard::from_bytes::<Animatable<f32>>(&bin).unwrap(), k);
        // Validation also runs when reading files.
        let unsorted = r#"{"keyframes":[{"time":1,"value":0},{"time":0,"value":1}]}"#;
        assert!(serde_json::from_str::<Animatable<f32>>(unsorted).unwrap_err().to_string().contains("increase"));
    }
}
