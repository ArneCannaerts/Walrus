//! Connects a compiled scene's inputs to [`Providers`]: what the host needs
//! to answer `Resources::input`.

use crate::runtime::{InputId, Providers, SourceId};
use crate::{Change, Reading};
use std::collections::HashSet;
use walrus_core::NextChange;
use walrus_scene::CompiledScene;
use walrus_scene::bind::Value;

impl Change {
    /// The same fact on the scene clock, seen at scene time `time`.
    pub fn on_scene_clock(self, time: f64) -> NextChange {
        match self {
            Change::Never => NextChange::Never,
            Change::After(d) => NextChange::At(time + d.as_secs_f64()),
            Change::Continuous => NextChange::Continuous,
        }
    }
}

/// One scene's inputs, bound to providers.
#[derive(Debug, Default)]
pub struct SceneInputs {
    /// By the scene's input index; `None` where the provider has no such field.
    ids: Vec<Option<InputId>>,
    /// Sampled and computed sources the scene reads.
    sources: HashSet<SourceId>,
}

impl SceneInputs {
    /// Binds every input of `scene`.
    pub fn bind(providers: &mut Providers, scene: &CompiledScene) -> SceneInputs {
        let decls: Vec<_> = scene.sources.iter().map(|s| s.decl()).collect();
        let mut sources = HashSet::new();
        let ids = scene
            .inputs
            .iter()
            .map(|input| {
                let id = providers.bind(decls.get(input.source as usize)?, &input.field)?;
                sources.insert(providers.source_of(id));
                Some(id)
            })
            .collect();
        SceneInputs { ids, sources }
    }

    /// The sources this scene reads; keep them sampling while it is visible.
    pub fn sources(&self) -> &HashSet<SourceId> {
        &self.sources
    }

    pub fn is_empty(&self) -> bool {
        self.sources.is_empty()
    }

    /// The scene's input `input` at scene time `time`.
    pub fn read(&self, providers: &Providers, input: u32, time: f64) -> Option<(Value, NextChange)> {
        let id = (*self.ids.get(input as usize)?)?;
        let Reading { value, change } = providers.read(id)?;
        Some((value, change.on_scene_clock(time)))
    }
}

/// Fixed values for every input: a scene as it looks at one moment, with
/// plausible readings for the sampled providers. For golden images,
/// thumbnails and the studio's preview of a scene whose data has not arrived.
#[derive(Debug)]
pub struct Preview {
    now: jiff::Timestamp,
    clocks: std::collections::HashMap<String, crate::time::TimeSource>,
}

impl Preview {
    /// Time sources show `unix_seconds`; the rest show sample readings.
    pub fn at(unix_seconds: i64) -> Preview {
        Preview { now: jiff::Timestamp::from_second(unix_seconds).expect("a timestamp in range"), clocks: Default::default() }
    }

    /// Moves the clock to `unix_seconds` (with a fraction).
    pub fn set_time(&mut self, unix_seconds: f64) {
        let whole = unix_seconds.floor();
        let nanos = ((unix_seconds - whole) * 1e9) as i32;
        if let Ok(t) = jiff::Timestamp::new(whole as i64, nanos) {
            self.now = t;
        }
    }

    /// The value of the scene's input `input`, if the provider knows the field.
    pub fn value(&mut self, scene: &CompiledScene, input: u32) -> Option<Value> {
        use walrus_scene::bind::{Field, Provider, Units};
        let input = scene.inputs.get(input as usize)?;
        let source = scene.sources.get(input.source as usize)?;
        let decl = source.decl();
        let name = match &input.field {
            Field::Strftime(_) => {
                let clock = self.clocks.entry(decl.key()).or_insert_with(|| crate::time::TimeSource::new(&decl));
                return clock.read_at(self.now, &input.field).map(|r| r.value);
            }
            Field::Named(name) => name.as_str(),
        };
        let number = |v: f64| Some(Value::Number(v));
        match decl.provider {
            Provider::Time => {
                let clock = self.clocks.entry(decl.key()).or_insert_with(|| crate::time::TimeSource::new(&decl));
                clock.read_at(self.now, &input.field).map(|r| r.value)
            }
            Provider::Cpu => match name {
                "total" => number(37.0),
                _ => number(12.0),
            },
            Provider::Ram => match name {
                "percent" => number(62.0),
                "used" => number(19.8e9),
                "free" => number(12.2e9),
                "total" => number(32.0e9),
                "used_gb" => number(19.8),
                _ => number(32.0),
            },
            Provider::Net => match name {
                "down" => number(1_250_000.0),
                "up" => number(80_000.0),
                "down_mbit" => number(10.0),
                _ => number(0.64),
            },
            Provider::Uptime => match name {
                "total" => number(277_000.0),
                "days" => number(3.0),
                "hours" => number(5.0),
                "minutes" => number(56.0),
                _ => number(40.0),
            },
            Provider::Weather => {
                let metric = decl.units.unwrap_or_default() == Units::Metric;
                let t = |c: f64| if metric { c } else { c * 1.8 + 32.0 };
                match name {
                    "temperature" => number(t(21.0)),
                    "feels_like" => number(t(20.0)),
                    "high" => number(t(24.0)),
                    "low" => number(t(15.0)),
                    "humidity" => number(58.0),
                    "wind" => number(14.0),
                    "wind_dir" => number(220.0),
                    "pressure" => number(1016.0),
                    "clouds" => number(40.0),
                    "precipitation" => number(0.0),
                    "code" => number(2.0),
                    "is_day" => number(1.0),
                    "condition" => Some(Value::text("Partly cloudy")),
                    "icon" => Some(Value::text("⛅")),
                    "unit" => Some(Value::text(if metric { "°C" } else { "°F" })),
                    "city" => Some(Value::text(decl.city.as_deref().unwrap_or(""))),
                    _ => None,
                }
            }
        }
    }
}
