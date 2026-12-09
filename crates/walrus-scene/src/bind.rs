//! Data bindings: how a scene reads live values (time, CPU load, weather).
//!
//! The renderer does not know what a widget is. A widget is an ordinary
//! group of nodes whose text and numeric properties read *values* that
//! providers publish:
//!
//! * a **template** in a text node: `"{time:%H:%M}"`, `"{cpu.total:.0}%"`;
//! * a **binding** on a numeric property: the minute hand's rotation reads
//!   `time.minute_f`, a ring's sweep reads `cpu.total`.
//!
//! Both name a *source* (an instance of a provider with its options) and a
//! *field* the provider publishes. This module is the pure half: the names
//! and units of every field, the template and format syntax, and the
//! mapping from a value to a property. The impure half (reading the clock,
//! the CPU, the network) lives in `walrus-widgets`.
//!
//! Sources are either one of the built-in names (`time`, `cpu`, `ram`, `net`,
//! `uptime`, `weather`), which use default options, or declared in the
//! scene's `sources` list under a name of the scene's choice with options
//! (`tokyo`: provider `time`, zone `Asia/Tokyo`).

use serde::{Deserialize, Serialize};
use std::sync::Arc;

/// A value a provider publishes.
#[derive(Clone, Debug, PartialEq)]
pub enum Value {
    Number(f64),
    Text(Arc<str>),
}

impl Value {
    pub fn text(s: impl AsRef<str>) -> Value {
        Value::Text(Arc::from(s.as_ref()))
    }

    pub fn as_number(&self) -> Option<f64> {
        match self {
            Value::Number(n) => Some(*n),
            Value::Text(_) => None,
        }
    }
}

/// The built-in providers.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Provider {
    /// Date and time in a time zone.
    #[default]
    Time,
    /// Processor load.
    Cpu,
    /// Memory use.
    Ram,
    /// Network throughput, summed over the active adapters.
    Net,
    /// Time since Windows started.
    Uptime,
    /// Current weather from Open-Meteo.
    Weather,
}

/// One value a provider publishes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FieldInfo {
    pub name: &'static str,
    /// Text rather than a number.
    pub text: bool,
    /// What a number means ("%", "bytes/s", "degrees", ...), for editors.
    pub unit: &'static str,
    pub doc: &'static str,
}

const fn num(name: &'static str, unit: &'static str, doc: &'static str) -> FieldInfo {
    FieldInfo { name, text: false, unit, doc }
}
const fn txt(name: &'static str, doc: &'static str) -> FieldInfo {
    FieldInfo { name, text: true, unit: "", doc }
}

const TIME_FIELDS: &[FieldInfo] = &[
    num("hour", "0-23", "Hour of the day"),
    num("hour12", "1-12", "Hour on a 12-hour clock"),
    num("minute", "0-59", "Minute"),
    num("second", "0-59", "Second; changes once a second"),
    num("second_f", "0-60", "Second with fraction; changes every frame (a smooth second hand)"),
    num("minute_f", "0-60", "Minute with fraction of the minute; changes once a second"),
    num("hour_f", "0-12", "Hour on a 12-hour dial with fraction of the hour; changes once a minute"),
    txt("ampm", "AM or PM"),
    num("day", "1-31", "Day of the month"),
    num("month", "1-12", "Month"),
    num("year", "", "Year"),
    num("weekday", "1-7", "Day of the week, Monday is 1"),
    txt("weekday_name", "Name of the weekday in the locale, e.g. Tuesday"),
    txt("weekday_short", "Short name of the weekday, e.g. Tue"),
    txt("month_name", "Name of the month in the locale, e.g. December"),
    txt("month_short", "Short name of the month, e.g. Dec"),
    num("day_of_year", "1-366", "Day of the year"),
    num("week", "1-53", "ISO week number"),
    num("unix", "seconds", "Seconds since 1970-01-01 UTC"),
    num("offset", "hours", "Offset from UTC including daylight saving"),
    txt("zone", "Name of the time zone"),
];

const CPU_FIELDS: &[FieldInfo] =
    &[num("total", "%", "Processor load over all cores, 0 to 100"), num("cores", "", "Number of logical processors")];

const RAM_FIELDS: &[FieldInfo] = &[
    num("percent", "%", "Memory in use, 0 to 100"),
    num("used", "bytes", "Memory in use"),
    num("free", "bytes", "Memory available"),
    num("total", "bytes", "Installed memory"),
    num("used_gb", "GB", "Memory in use"),
    num("total_gb", "GB", "Installed memory"),
];

const NET_FIELDS: &[FieldInfo] = &[
    num("down", "bytes/s", "Download rate"),
    num("up", "bytes/s", "Upload rate"),
    num("down_mbit", "Mbit/s", "Download rate"),
    num("up_mbit", "Mbit/s", "Upload rate"),
];

const UPTIME_FIELDS: &[FieldInfo] = &[
    num("total", "seconds", "Seconds since Windows started"),
    num("days", "", "Whole days"),
    num("hours", "0-23", "Hours after the whole days"),
    num("minutes", "0-59", "Minutes after the whole hours"),
    num("seconds", "0-59", "Seconds after the whole minutes"),
];

const WEATHER_FIELDS: &[FieldInfo] = &[
    num("temperature", "degrees", "Temperature now (units option: metric is Celsius, imperial Fahrenheit)"),
    num("feels_like", "degrees", "Apparent temperature"),
    num("high", "degrees", "Today's highest temperature"),
    num("low", "degrees", "Today's lowest temperature"),
    num("humidity", "%", "Relative humidity"),
    num("wind", "km/h or mph", "Wind speed"),
    num("wind_dir", "degrees", "Direction the wind comes from, 0 is north"),
    num("pressure", "hPa", "Air pressure at sea level"),
    num("clouds", "%", "Cloud cover"),
    num("precipitation", "mm", "Precipitation in the last hour"),
    num("code", "", "WMO weather code"),
    num("is_day", "0 or 1", "1 during daylight"),
    txt("condition", "Description, e.g. Partly cloudy"),
    txt("icon", "An emoji for the condition"),
    txt("unit", "Temperature unit, °C or °F"),
    txt("city", "Name of the place"),
];

impl Provider {
    pub const ALL: [Provider; 6] = [Provider::Time, Provider::Cpu, Provider::Ram, Provider::Net, Provider::Uptime, Provider::Weather];

    /// The name a scene uses for the provider's default source.
    pub fn name(self) -> &'static str {
        match self {
            Provider::Time => "time",
            Provider::Cpu => "cpu",
            Provider::Ram => "ram",
            Provider::Net => "net",
            Provider::Uptime => "uptime",
            Provider::Weather => "weather",
        }
    }

    pub fn from_name(name: &str) -> Option<Provider> {
        Provider::ALL.into_iter().find(|p| p.name() == name)
    }

    pub fn fields(self) -> &'static [FieldInfo] {
        match self {
            Provider::Time => TIME_FIELDS,
            Provider::Cpu => CPU_FIELDS,
            Provider::Ram => RAM_FIELDS,
            Provider::Net => NET_FIELDS,
            Provider::Uptime => UPTIME_FIELDS,
            Provider::Weather => WEATHER_FIELDS,
        }
    }

    pub fn field(self, name: &str) -> Option<&'static FieldInfo> {
        self.fields().iter().find(|f| f.name == name)
    }

    /// Whether the provider answers `%` format fields (`{time:%H:%M}`).
    pub fn formats_time(self) -> bool {
        self == Provider::Time
    }
}

/// A named instance of a provider, with its options. Scenes declare these
/// to show another time zone, another place or another refresh rate than
/// the built-in default source of the same provider.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SourceDecl {
    /// The name bindings and templates use (`tokyo.hour`). Letters, digits
    /// and underscores; must not be a provider's name unless it is that
    /// provider (which then replaces the default source).
    pub name: String,
    pub provider: Provider,
    /// Time: an IANA zone such as `Europe/Brussels`; the system zone when absent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub zone: Option<String>,
    /// Time: names of weekdays and months, e.g. `nl-BE`; the Windows
    /// display language when absent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub locale: Option<String>,
    /// Polled providers: seconds between samples (weather: at least 300).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub interval: Option<f32>,
    /// Weather: a place to look up; or give `latitude` and `longitude`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub city: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub latitude: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub longitude: Option<f64>,
    /// Weather: `metric` (default) or `imperial`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub units: Option<Units>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Units {
    #[default]
    Metric,
    Imperial,
}

impl SourceDecl {
    /// The built-in default source of `provider`.
    pub fn default_for(provider: Provider) -> SourceDecl {
        SourceDecl { name: provider.name().to_owned(), provider, ..Default::default() }
    }

    /// Two sources with the same key share one running instance, whatever
    /// their names.
    pub fn key(&self) -> String {
        format!(
            "{}|{}|{}|{}|{}|{:?}|{:?}|{:?}",
            self.provider.name(),
            self.zone.as_deref().unwrap_or(""),
            self.locale.as_deref().unwrap_or(""),
            self.interval.map_or(String::new(), |i| i.to_string()),
            self.city.as_deref().unwrap_or("").to_lowercase(),
            self.latitude,
            self.longitude,
            self.units.unwrap_or_default(),
        )
    }

    /// Checks the options the provider uses.
    pub fn validate(&self) -> Result<(), String> {
        let provider = self.provider;
        if self.name.is_empty() || !self.name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_') {
            return Err(format!("name {:?} must be letters, digits and underscores", self.name));
        }
        if self.name.chars().next().is_some_and(|c| c.is_ascii_digit()) {
            return Err(format!("name {:?} must not start with a digit", self.name));
        }
        if let Some(other) = Provider::from_name(&self.name)
            && other != provider
        {
            return Err(format!("name {:?} is the built-in {} source; pick another name", self.name, other.name()));
        }
        if self.zone.is_some() && provider != Provider::Time {
            return Err("only time sources have a zone".into());
        }
        if self.locale.is_some() && provider != Provider::Time {
            return Err("only time sources have a locale".into());
        }
        if (self.city.is_some() || self.latitude.is_some() || self.longitude.is_some() || self.units.is_some()) && provider != Provider::Weather
        {
            return Err("city, latitude, longitude and units are for weather sources".into());
        }
        if let Some(i) = self.interval {
            if !i.is_finite() || i <= 0.0 {
                return Err("interval must be a positive number of seconds".into());
            }
            if matches!(provider, Provider::Time | Provider::Uptime) {
                return Err(format!("{} is computed when read and has no interval", provider.name()));
            }
        }
        if self.latitude.is_some() != self.longitude.is_some() {
            return Err("latitude and longitude go together".into());
        }
        if let (Some(la), Some(lo)) = (self.latitude, self.longitude)
            && !((-90.0..=90.0).contains(&la) && (-180.0..=180.0).contains(&lo))
        {
            return Err("latitude must be within ±90 and longitude within ±180".into());
        }
        if provider == Provider::Weather && self.city.is_none() && self.latitude.is_none() {
            return Err("weather needs a city or a latitude and longitude".into());
        }
        Ok(())
    }
}

/// The field a reference reads.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Field {
    /// One of the provider's published fields.
    Named(String),
    /// The time formatted with `%` specifiers, e.g. `%H:%M`.
    Strftime(String),
}

/// A source and the field read from it.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct Reference {
    pub source: String,
    pub field: Field,
}

/// How often a time value changes.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Granularity {
    Day,
    Hour,
    Minute,
    Second,
}

/// Checks a strftime-style format and says how often its output changes
/// (the finest unit it shows).
///
/// Supported: `%Y %y %m %d %e %H %I %M %S %p %A %a %B %b %h %j %u %w %V
/// %Z %z %F %T %R %D %%`, and a `-` after the `%` (`%-d`) to drop the
/// padding of numbers.
pub fn check_strftime(format: &str) -> Result<Granularity, String> {
    let mut granularity = Granularity::Day;
    let mut chars = format.chars();
    while let Some(c) = chars.next() {
        if c != '%' {
            continue;
        }
        let mut spec = chars.next().ok_or("ends with a lone %")?;
        if spec == '-' {
            spec = chars.next().ok_or("ends with %-")?;
        }
        let unit = match spec {
            'S' | 'T' => Granularity::Second,
            'M' | 'R' => Granularity::Minute,
            'H' | 'I' | 'p' | 'Z' | 'z' => Granularity::Hour,
            'Y' | 'y' | 'm' | 'd' | 'e' | 'A' | 'a' | 'B' | 'b' | 'h' | 'j' | 'u' | 'w' | 'V' | 'F' | 'D' | '%' => Granularity::Day,
            other => return Err(format!("%{other} is not supported")),
        };
        granularity = granularity.max(unit);
    }
    Ok(granularity)
}

impl Reference {
    /// Parses `source.field`.
    pub fn parse_path(path: &str) -> Result<Reference, String> {
        let (source, field) = path.split_once('.').ok_or_else(|| format!("{path:?} must look like source.field"))?;
        if source.is_empty() || field.is_empty() || field.contains('.') {
            return Err(format!("{path:?} must look like source.field"));
        }
        Ok(Reference { source: source.to_owned(), field: Field::Named(field.to_owned()) })
    }
}

/// Every name a scene's references can use: its declared sources and the
/// built-in provider names that are not declared.
pub fn provider_of(sources: &[SourceDecl], name: &str) -> Option<Provider> {
    sources.iter().find(|s| s.name == name).map(|s| s.provider).or_else(|| Provider::from_name(name))
}

/// Checks that `r` names a source and a field it publishes. Returns the
/// field's description for a named field; `None` for a formatted time.
pub fn check_reference(sources: &[SourceDecl], r: &Reference) -> Result<Option<&'static FieldInfo>, String> {
    let provider = provider_of(sources, &r.source).ok_or_else(|| format!("{:?} is not a source (declare it in \"sources\")", r.source))?;
    match &r.field {
        Field::Named(name) => provider.field(name).map(Some).ok_or_else(|| {
            let known: Vec<&str> = provider.fields().iter().map(|f| f.name).collect();
            format!("{} has no field {name:?} (it has {})", r.source, known.join(", "))
        }),
        Field::Strftime(format) => {
            if !provider.formats_time() {
                return Err(format!("{} cannot format a time", r.source));
            }
            check_strftime(format).map_err(|e| format!("time format {format:?}: {e}"))?;
            Ok(None)
        }
    }
}

// ---------------------------------------------------------------------------
// Number and text formats

/// How a value is written into a template.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct Format {
    pub kind: FormatKind,
    /// Minimum width.
    pub width: u8,
    /// Pad with zeros instead of spaces.
    pub zero: bool,
    pub precision: Option<u8>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum FormatKind {
    /// Numbers as short as they can be (`12`, `12.5`); text as is.
    #[default]
    Plain,
    /// 1536 as `1.5 KB`.
    Bytes,
    /// Bytes per second: `1.5 MB/s`.
    Rate,
    /// Seconds as `3d 4h`, `5h 12m` or `7m 9s`.
    Duration,
    /// Seconds as `04:12:09`.
    Clock,
    Upper,
    Lower,
    /// The first letter of each word in capitals.
    Title,
}

impl Format {
    /// Parses what follows the `:` in `{source.field:spec}`: empty,
    /// `[0][width][.precision]`, or one of `bytes rate dur clock upper lower
    /// title`.
    pub fn parse(spec: &str) -> Result<Format, String> {
        let kind = match spec {
            "" => FormatKind::Plain,
            "bytes" => FormatKind::Bytes,
            "rate" => FormatKind::Rate,
            "dur" => FormatKind::Duration,
            "clock" => FormatKind::Clock,
            "upper" => FormatKind::Upper,
            "lower" => FormatKind::Lower,
            "title" => FormatKind::Title,
            _ => return Self::parse_number(spec),
        };
        Ok(Format { kind, ..Default::default() })
    }

    fn parse_number(spec: &str) -> Result<Format, String> {
        let bad = || format!("format {spec:?} is not [0][width][.precision], bytes, rate, dur, clock, upper, lower or title");
        let (head, precision) = match spec.split_once('.') {
            Some((h, p)) => (h, Some(p.parse::<u8>().ok().filter(|p| *p <= 9).ok_or_else(bad)?)),
            None => (spec, None),
        };
        let zero = head.starts_with('0') && head.len() > 1;
        let width = if head.is_empty() { 0 } else { head.parse::<u8>().ok().filter(|w| *w <= 40).ok_or_else(bad)? };
        Ok(Format { kind: FormatKind::Plain, width, zero, precision })
    }

    /// Writes `value`.
    pub fn apply(&self, value: &Value) -> String {
        match value {
            Value::Text(t) => match self.kind {
                FormatKind::Upper => t.to_uppercase(),
                FormatKind::Lower => t.to_lowercase(),
                FormatKind::Title => title_case(t),
                _ => t.to_string(),
            },
            Value::Number(n) => self.number(*n),
        }
    }

    fn number(&self, n: f64) -> String {
        if !n.is_finite() {
            return "--".into();
        }
        match self.kind {
            FormatKind::Bytes => bytes(n),
            FormatKind::Rate => format!("{}/s", bytes(n)),
            FormatKind::Duration => duration(n),
            FormatKind::Clock => clock(n),
            _ => {
                let s = match self.precision {
                    Some(p) => format!("{:.*}", p as usize, n),
                    None => plain(n),
                };
                // Rounding a tiny negative number must not print `-0`.
                let s = if s.trim_start_matches('-').chars().all(|c| c == '0' || c == '.') { s.trim_start_matches('-').to_owned() } else { s };
                pad(s, self.width as usize, self.zero)
            }
        }
    }
}

fn title_case(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut start = true;
    for c in s.chars() {
        if start {
            out.extend(c.to_uppercase());
        } else {
            out.extend(c.to_lowercase());
        }
        start = c.is_whitespace() || c == '-';
    }
    out
}

fn plain(n: f64) -> String {
    if n.fract() == 0.0 && n.abs() < 1e15 {
        return format!("{}", n as i64);
    }
    let s = format!("{n:.4}");
    s.trim_end_matches('0').trim_end_matches('.').to_owned()
}

fn pad(s: String, width: usize, zero: bool) -> String {
    if s.len() >= width {
        return s;
    }
    let fill = width - s.len();
    if zero {
        match s.strip_prefix('-') {
            Some(rest) => format!("-{}{rest}", "0".repeat(fill)),
            None => format!("{}{s}", "0".repeat(fill)),
        }
    } else {
        format!("{}{s}", " ".repeat(fill))
    }
}

fn bytes(n: f64) -> String {
    const UNITS: [&str; 5] = ["B", "KB", "MB", "GB", "TB"];
    let mut v = n.max(0.0);
    let mut unit = 0;
    while v >= 1024.0 && unit < UNITS.len() - 1 {
        v /= 1024.0;
        unit += 1;
    }
    if unit == 0 {
        format!("{} B", v.round() as u64)
    } else if v < 10.0 {
        format!("{v:.2} {}", UNITS[unit])
    } else if v < 100.0 {
        format!("{v:.1} {}", UNITS[unit])
    } else {
        format!("{v:.0} {}", UNITS[unit])
    }
}

fn duration(seconds: f64) -> String {
    let s = seconds.max(0.0) as u64;
    let (d, h, m, sec) = (s / 86_400, s / 3600 % 24, s / 60 % 60, s % 60);
    if d > 0 {
        format!("{d}d {h}h")
    } else if h > 0 {
        format!("{h}h {m}m")
    } else {
        format!("{m}m {sec}s")
    }
}

fn clock(seconds: f64) -> String {
    let s = seconds.max(0.0) as u64;
    format!("{:02}:{:02}:{:02}", s / 3600, s / 60 % 60, s % 60)
}

// ---------------------------------------------------------------------------
// Templates

/// One piece of a text template.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum Part {
    Literal(String),
    Value { reference: Reference, format: Format },
}

/// A text with `{...}` placeholders. `{{` and `}}` write braces.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Template {
    pub parts: Vec<Part>,
}

impl Template {
    pub fn parse(text: &str) -> Result<Template, String> {
        let mut parts = Vec::new();
        let mut literal = String::new();
        let mut chars = text.chars().peekable();
        while let Some(c) = chars.next() {
            match c {
                '{' if chars.peek() == Some(&'{') => {
                    chars.next();
                    literal.push('{');
                }
                '}' if chars.peek() == Some(&'}') => {
                    chars.next();
                    literal.push('}');
                }
                '}' => return Err("a lone } (write }} for a brace)".into()),
                '{' => {
                    let mut inner = String::new();
                    loop {
                        match chars.next() {
                            Some('}') => break,
                            Some('{') | None => return Err("a { without a closing } (write {{ for a brace)".into()),
                            Some(c) => inner.push(c),
                        }
                    }
                    if !literal.is_empty() {
                        parts.push(Part::Literal(std::mem::take(&mut literal)));
                    }
                    parts.push(Self::placeholder(&inner)?);
                }
                c => literal.push(c),
            }
        }
        if !literal.is_empty() {
            parts.push(Part::Literal(literal));
        }
        Ok(Template { parts })
    }

    fn placeholder(inner: &str) -> Result<Part, String> {
        let (path, spec) = match inner.split_once(':') {
            Some((p, s)) => (p.trim(), s),
            None => (inner.trim(), ""),
        };
        if spec.starts_with('%') {
            if path.is_empty() || path.contains('.') {
                return Err(format!("{{{inner}}}: a time format goes after a source name, like {{time:%H:%M}}"));
            }
            return Ok(Part::Value {
                reference: Reference { source: path.to_owned(), field: Field::Strftime(spec.to_owned()) },
                format: Format::default(),
            });
        }
        let reference = Reference::parse_path(path).map_err(|e| format!("{{{inner}}}: {e}"))?;
        let format = Format::parse(spec).map_err(|e| format!("{{{inner}}}: {e}"))?;
        Ok(Part::Value { reference, format })
    }

    /// Whether the text has no placeholders.
    pub fn is_literal(&self) -> bool {
        self.parts.iter().all(|p| matches!(p, Part::Literal(_)))
    }

    pub fn references(&self) -> impl Iterator<Item = &Reference> {
        self.parts.iter().filter_map(|p| match p {
            Part::Value { reference, .. } => Some(reference),
            Part::Literal(_) => None,
        })
    }
}

// ---------------------------------------------------------------------------
// Bindings on numeric properties

/// A property a binding drives.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Target {
    /// Node opacity, 0 to 1.
    Opacity,
    /// Degrees, clockwise.
    Rotation,
    /// Both axes.
    Scale,
    ScaleX,
    ScaleY,
    /// Position.
    X,
    Y,
    /// A sweep mask's extent in degrees (`mask` says which mask).
    Sweep,
    /// A mask's own opacity (`mask` says which mask).
    MaskOpacity,
}

impl Target {
    pub fn is_mask(self) -> bool {
        matches!(self, Target::Sweep | Target::MaskOpacity)
    }
}

/// Maps a value linearly: `from[0]` becomes `to[0]` and `from[1]` becomes
/// `to[1]`.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Mapping {
    pub from: [f64; 2],
    pub to: [f64; 2],
    /// Stay between `to[0]` and `to[1]` for values outside `from`.
    #[serde(default = "yes", skip_serializing_if = "is_true")]
    pub clamp: bool,
}

fn yes() -> bool {
    true
}
fn is_true(v: &bool) -> bool {
    *v
}

impl Mapping {
    pub fn apply(&self, v: f64) -> f64 {
        let t = (v - self.from[0]) / (self.from[1] - self.from[0]);
        let t = if self.clamp { t.clamp(0.0, 1.0) } else { t };
        self.to[0] + t * (self.to[1] - self.to[0])
    }

    pub fn is_valid(&self) -> bool {
        self.from.iter().chain(&self.to).all(|v| v.is_finite()) && self.from[0] != self.from[1]
    }
}

/// Drives a numeric property of a node (or one of its masks) from a value.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Binding {
    pub target: Target,
    /// Which of the node's masks, for mask targets.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mask: Option<usize>,
    /// `source.field`, a numeric field.
    pub source: String,
    /// The value itself when absent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub map: Option<Mapping>,
}

impl Binding {
    pub fn reference(&self) -> Result<Reference, String> {
        Reference::parse_path(&self.source)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fmt(spec: &str, v: f64) -> String {
        Format::parse(spec).unwrap().apply(&Value::Number(v))
    }

    #[test]
    fn numbers_are_short_by_default() {
        assert_eq!(fmt("", 12.0), "12");
        assert_eq!(fmt("", 12.5), "12.5");
        assert_eq!(fmt("", 37.400000000000006), "37.4");
        assert_eq!(fmt("", -3.0), "-3");
        assert_eq!(fmt("", f64::NAN), "--");
    }

    #[test]
    fn precision_width_and_zero_padding() {
        assert_eq!(fmt(".0", 12.5), "12");
        assert_eq!(fmt(".1", 12.46), "12.5");
        assert_eq!(fmt(".2", 3.0), "3.00");
        assert_eq!(fmt("02", 7.0), "07");
        assert_eq!(fmt("02", 12.0), "12");
        assert_eq!(fmt("03", -7.0), "-07");
        assert_eq!(fmt("4", 7.0), "   7");
        assert_eq!(fmt("05.1", 7.25), "007.2");
        assert_eq!(fmt(".0", -0.2), "0", "no negative zero");
        assert_eq!(fmt(".1", -0.04), "0.0");
    }

    #[test]
    fn sizes_rates_and_durations() {
        assert_eq!(fmt("bytes", 512.0), "512 B");
        assert_eq!(fmt("bytes", 1536.0), "1.50 KB");
        assert_eq!(fmt("bytes", 15.0 * 1024.0 * 1024.0), "15.0 MB");
        assert_eq!(fmt("bytes", 250.0 * 1024.0 * 1024.0 * 1024.0), "250 GB");
        assert_eq!(fmt("rate", 2048.0), "2.00 KB/s");
        assert_eq!(fmt("dur", 3.0 * 86400.0 + 4.0 * 3600.0 + 59.0), "3d 4h");
        assert_eq!(fmt("dur", 5.0 * 3600.0 + 12.0 * 60.0), "5h 12m");
        assert_eq!(fmt("dur", 7.0 * 60.0 + 9.0), "7m 9s");
        assert_eq!(fmt("clock", 4.0 * 3600.0 + 12.0 * 60.0 + 9.0), "04:12:09");
    }

    #[test]
    fn text_values_pass_through_or_change_case() {
        let t = Value::text("Partly cloudy");
        assert_eq!(Format::parse("").unwrap().apply(&t), "Partly cloudy");
        assert_eq!(Format::parse(".0").unwrap().apply(&t), "Partly cloudy");
        assert_eq!(Format::parse("upper").unwrap().apply(&t), "PARTLY CLOUDY");
        assert_eq!(Format::parse("lower").unwrap().apply(&t), "partly cloudy");
        assert_eq!(Format::parse("title").unwrap().apply(&Value::text("dinsdag 9 DECEMBER")), "Dinsdag 9 December");
    }

    #[test]
    fn bad_formats_are_rejected() {
        for bad in ["x", ".", ".x", "0x", ".10", "99999", "bytes2"] {
            assert!(Format::parse(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn templates_mix_text_and_values() {
        let t = Template::parse("{cpu.total:.0}% at {time:%H:%M} {{ok}}").unwrap();
        assert_eq!(t.parts.len(), 4);
        assert_eq!(
            t.parts[0],
            Part::Value { reference: Reference::parse_path("cpu.total").unwrap(), format: Format { precision: Some(0), ..Default::default() } }
        );
        assert_eq!(t.parts[1], Part::Literal("% at ".into()));
        assert!(matches!(&t.parts[2], Part::Value { reference: Reference { source, field: Field::Strftime(f) }, .. } if source == "time" && f == "%H:%M"));
        assert_eq!(t.parts[3], Part::Literal(" {ok}".into()));
        assert!(Template::parse("plain {{text}}").unwrap().is_literal());
        assert_eq!(t.references().count(), 2);
    }

    #[test]
    fn broken_templates_are_reported() {
        for bad in ["{cpu.total", "cpu.total}", "{cpu}", "{cpu.}", "{.x}", "{cpu.total:zz}", "{time.hour:%H}", "{a.b.c}", "x {a{b}"] {
            assert!(Template::parse(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn references_are_checked_against_the_schema() {
        let tokyo = SourceDecl { name: "tokyo".into(), provider: Provider::Time, zone: Some("Asia/Tokyo".into()), ..Default::default() };
        let sources = [tokyo];
        let ok = |s: &str| check_reference(&sources, &Reference::parse_path(s).unwrap());
        assert!(ok("time.hour").is_ok());
        assert!(ok("tokyo.hour_f").is_ok());
        assert!(ok("cpu.total").is_ok());
        assert!(ok("cpu.nope").unwrap_err().contains("total"));
        assert!(ok("paris.hour").unwrap_err().contains("not a source"));
        let fmt = Reference { source: "tokyo".into(), field: Field::Strftime("%A %-d %B".into()) };
        assert_eq!(check_reference(&sources, &fmt), Ok(None));
        let on_cpu = Reference { source: "cpu".into(), field: Field::Strftime("%H".into()) };
        assert!(check_reference(&sources, &on_cpu).is_err());
        let bad = Reference { source: "time".into(), field: Field::Strftime("%Q".into()) };
        assert!(check_reference(&sources, &bad).is_err());
    }

    #[test]
    fn time_formats_know_how_often_they_change() {
        assert_eq!(check_strftime("%H:%M"), Ok(Granularity::Minute));
        assert_eq!(check_strftime("%H:%M:%S"), Ok(Granularity::Second));
        assert_eq!(check_strftime("%T"), Ok(Granularity::Second));
        assert_eq!(check_strftime("%I %p"), Ok(Granularity::Hour));
        assert_eq!(check_strftime("%-d %B %Y"), Ok(Granularity::Day));
        assert_eq!(check_strftime("no specifiers"), Ok(Granularity::Day));
        assert!(check_strftime("%").is_err());
        assert!(check_strftime("%-").is_err());
        assert!(check_strftime("%Q").is_err());
    }

    #[test]
    fn source_options_are_validated() {
        let time = |f: fn(&mut SourceDecl)| {
            let mut s = SourceDecl { name: "tokyo".into(), provider: Provider::Time, ..Default::default() };
            f(&mut s);
            s.validate()
        };
        assert!(time(|_| {}).is_ok());
        assert!(time(|s| s.zone = Some("Asia/Tokyo".into())).is_ok());
        assert!(time(|s| s.name = "has space".into()).is_err());
        assert!(time(|s| s.name = "cpu".into()).is_err(), "built-in names are taken by their provider");
        assert!(time(|s| s.name = "time".into()).is_ok(), "but a time source may replace the default");
        assert!(time(|s| s.city = Some("Ghent".into())).is_err());
        assert!(time(|s| s.interval = Some(5.0)).is_err());
        assert!(time(|s| s.name = "1st".into()).is_err());
        let weather = |f: fn(&mut SourceDecl)| {
            let mut s = SourceDecl { name: "home".into(), provider: Provider::Weather, ..Default::default() };
            f(&mut s);
            s.validate()
        };
        assert!(weather(|_| {}).is_err(), "needs a place");
        assert!(weather(|s| s.city = Some("Ghent".into())).is_ok());
        assert!(weather(|s| s.latitude = Some(51.0)).is_err(), "latitude without longitude");
        assert!(weather(|s| (s.latitude, s.longitude) = (Some(51.0), Some(3.7))).is_ok());
        assert!(weather(|s| (s.latitude, s.longitude) = (Some(91.0), Some(3.7))).is_err());
    }

    #[test]
    fn equal_options_share_a_key() {
        let a = SourceDecl { name: "a".into(), provider: Provider::Weather, city: Some("Ghent".into()), ..Default::default() };
        let b = SourceDecl { name: "b".into(), city: Some("GHENT".into()), ..a.clone() };
        let c = SourceDecl { name: "c".into(), city: Some("Bruges".into()), ..a.clone() };
        assert_eq!(a.key(), b.key());
        assert_ne!(a.key(), c.key());
    }

    #[test]
    fn mappings_scale_and_clamp() {
        let m = Mapping { from: [0.0, 100.0], to: [0.0, 360.0], clamp: true };
        assert_eq!(m.apply(50.0), 180.0);
        assert_eq!(m.apply(150.0), 360.0);
        assert_eq!(m.apply(-5.0), 0.0);
        let free = Mapping { clamp: false, ..m };
        assert_eq!(free.apply(150.0), 540.0);
        let inverted = Mapping { from: [0.0, 1.0], to: [1.0, 0.2], clamp: true };
        assert!((inverted.apply(0.5) - 0.6).abs() < 1e-12);
        assert!(!Mapping { from: [1.0, 1.0], to: [0.0, 1.0], clamp: true }.is_valid());
    }

    #[test]
    fn bindings_round_trip_through_json() {
        let json = r#"{ "target": "sweep", "mask": 1, "source": "cpu.total", "map": { "from": [0, 100], "to": [0, 360] } }"#;
        let b: Binding = serde_json::from_str(json).unwrap();
        assert_eq!(b.target, Target::Sweep);
        assert_eq!(b.mask, Some(1));
        assert!(b.map.unwrap().clamp);
        let again: Binding = serde_json::from_str(&serde_json::to_string(&b).unwrap()).unwrap();
        assert_eq!(again, b);
        assert!(serde_json::from_str::<Binding>(r#"{ "target": "opacity", "source": "cpu.total", "extra": 1 }"#).is_err());
    }

    #[test]
    fn field_tables_have_unique_names() {
        for p in Provider::ALL {
            let mut names: Vec<&str> = p.fields().iter().map(|f| f.name).collect();
            names.sort_unstable();
            let n = names.len();
            names.dedup();
            assert_eq!(names.len(), n, "{}", p.name());
            assert_eq!(Provider::from_name(p.name()), Some(p));
        }
    }
}
