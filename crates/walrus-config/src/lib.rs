//! The settings file (`%APPDATA%\Walrus\settings.toml`), shared by the host
//! (which reads it) and the studio (which edits it).
//!
//! Which image, video or scene each monitor shows and how it is fitted.
//! Monitors are matched by identity (see [`walrus_core::MonitorId`]), so an
//! entry follows its monitor across reboots, port changes and re-plugging.
//! Monitors without an entry use the `[wallpaper]` defaults.
//!
//! Monitors can be put in a `[[group]]`: a spanned group shows one wallpaper
//! across all its monitors, a mirrored group shows the same wallpaper on each.

pub mod edit;
pub mod profiles;

use glam::Vec2;
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use walrus_core::span::{self, SpanLayout, SpanMember, SpanPlacement};
use walrus_core::{Color, FitMode, FocalPoint, MonitorId, MonitorInfo, match_monitors};

/// Current version of the file format. Older files are migrated on load.
pub const FORMAT_VERSION: u32 = 1;

#[derive(Debug, thiserror::Error)]
pub enum ConfigError {
    #[error("could not read {path}: {source}")]
    Read { path: PathBuf, source: std::io::Error },
    #[error("{path} is not valid: {message}")]
    Parse { path: PathBuf, message: String },
    #[error("{path} has format_version {found}; this version of Walrus understands up to {FORMAT_VERSION}")]
    TooNew { path: PathBuf, found: u32 },
}

/// The whole file.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Config {
    #[serde(default = "format_version")]
    pub format_version: u32,
    /// Defaults for every monitor.
    #[serde(default)]
    pub wallpaper: WallpaperSpec,
    /// Monitor groups (span or mirror).
    #[serde(default, rename = "group", skip_serializing_if = "Vec::is_empty")]
    pub groups: Vec<GroupEntry>,
    /// Per-monitor overrides.
    #[serde(default, rename = "monitor", skip_serializing_if = "Vec::is_empty")]
    pub monitors: Vec<MonitorEntry>,
    /// When animation pauses and how fast it may run.
    #[serde(default, skip_serializing_if = "Behavior::is_default")]
    pub behavior: Behavior,
    /// The language of the studio and the tray menu.
    #[serde(default, skip_serializing_if = "UiSettings::is_default")]
    pub ui: UiSettings,
    /// Set in files kept in the profiles folder: which monitors they are for.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub profile: Option<ProfileInfo>,
}

/// When the host animates.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct Behavior {
    /// Pause animated wallpapers while the PC runs on battery.
    pub pause_on_battery: bool,
    /// Pause them while Windows' battery saver is on.
    pub pause_on_battery_saver: bool,
    /// Pause them while a window covers the wallpaper: a maximized or
    /// full-screen app (a game, a video).
    pub pause_when_covered: bool,
    /// Most frames per second for continuous animation (monitors with a
    /// lower refresh rate go lower still).
    pub max_fps: u32,
}

/// How the programs talk to the user.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct UiSettings {
    pub language: walrus_i18n::Language,
}

impl UiSettings {
    fn is_default(&self) -> bool {
        *self == UiSettings::default()
    }
}

/// Limits of [`Behavior::max_fps`].
pub const FPS_RANGE: std::ops::RangeInclusive<u32> = 5..=240;

impl Default for Behavior {
    fn default() -> Self {
        Self { pause_on_battery: false, pause_on_battery_saver: true, pause_when_covered: true, max_fps: 60 }
    }
}

impl Behavior {
    fn is_default(&self) -> bool {
        *self == Behavior::default()
    }
}

/// Which monitors a profile is for.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProfileInfo {
    /// Shown in the studio; the file name is the profile's identity.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub name: String,
    /// The monitors (as `MonitorId::short_key`, e.g. `IVM5641#4`) whose
    /// exact connection switches the host to this profile. Without any, the
    /// profile is only applied by hand.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub monitors: Vec<String>,
}

fn format_version() -> u32 {
    FORMAT_VERSION
}

impl Default for Config {
    fn default() -> Self {
        Self {
            format_version: FORMAT_VERSION,
            wallpaper: WallpaperSpec::default(),
            groups: Vec::new(),
            monitors: Vec::new(),
            behavior: Behavior::default(),
            ui: UiSettings::default(),
            profile: None,
        }
    }
}

/// Wallpaper settings where every field may be left out (inherit).
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WallpaperSpec {
    /// Image file. Relative paths are relative to the config file. When no
    /// image or scene is set anywhere, the image Windows itself uses is shown.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub image: Option<PathBuf>,
    /// Scene: a `scene.json` file, or the folder that holds one. Replaces `image`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub scene: Option<PathBuf>,
    /// Video file (MP4 and whatever else Windows can decode), looping, silent.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub video: Option<PathBuf>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub fit: Option<FitMode>,
    /// Point of interest, `[x, y]` in 0..1 of the image; cropping keeps it in view.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub focal: Option<[f32; 2]>,
    /// Pixel scale for `center` and `tile`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub scale: Option<f32>,
    /// Shown where the image does not cover (contain, center) and while loading fails.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub background: Option<Color>,
}

impl WallpaperSpec {
    /// `self`, with unset fields taken from `base`. The content (image or
    /// scene) is inherited as a whole: a monitor that sets an image does not
    /// also inherit a default scene.
    fn over(&self, base: &WallpaperSpec) -> WallpaperSpec {
        let content = if self.has_content() { self } else { base };
        WallpaperSpec {
            image: content.image.clone(),
            scene: content.scene.clone(),
            video: content.video.clone(),
            fit: self.fit.or(base.fit),
            focal: self.focal.or(base.focal),
            scale: self.scale.or(base.scale),
            background: self.background.or(base.background),
        }
    }

    pub(crate) fn has_content(&self) -> bool {
        self.image.is_some() || self.scene.is_some() || self.video.is_some()
    }

    fn has_style(&self) -> bool {
        self.fit.is_some() || self.focal.is_some() || self.scale.is_some()
    }

    fn paths_mut(&mut self) -> [&mut Option<PathBuf>; 3] {
        [&mut self.image, &mut self.scene, &mut self.video]
    }
}

/// How a group shows its wallpaper.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GroupMode {
    /// One wallpaper across all monitors of the group.
    Span,
    /// The same wallpaper on each monitor, fitted to each.
    Mirror,
}

/// One `[[group]]` table.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GroupEntry {
    /// Referenced by `group = "..."` in `[[monitor]]` tables.
    pub name: String,
    pub mode: GroupMode,
    /// For `span`: line monitors up by their desktop arrangement in pixels,
    /// or by their real size in millimetres.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub layout: Option<SpanLayout>,
    /// The group's wallpaper. Unset fields come from `[wallpaper]`.
    #[serde(flatten)]
    pub wallpaper: WallpaperSpec,
}

/// One `[[monitor]]` table: identity fields plus overrides.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MonitorEntry {
    /// Your own label, for reading the file. Not used for matching.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    /// EDID manufacturer code, e.g. "DEL".
    #[serde(default)]
    pub manufacturer: String,
    /// EDID product code.
    #[serde(default)]
    pub product: u16,
    /// Connector instance; tells identical monitors apart.
    #[serde(default)]
    pub connector: u32,
    /// Windows device path of the monitor on its port (most specific).
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub device_path: String,

    /// The `[[group]]` this monitor belongs to.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub group: Option<String>,
    /// Top-left corner in millimetres, for spans with `layout = "physical"`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub position_mm: Option<[f32; 2]>,
    /// Visible size in millimetres, when the monitor reports a wrong one.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub size_mm: Option<[f32; 2]>,

    #[serde(skip_serializing_if = "Option::is_none")]
    pub image: Option<PathBuf>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub scene: Option<PathBuf>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub video: Option<PathBuf>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub fit: Option<FitMode>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub focal: Option<[f32; 2]>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub scale: Option<f32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub background: Option<Color>,
}

impl MonitorEntry {
    /// An entry for `monitor` with no overrides, for `--list-monitors`.
    pub fn for_monitor(monitor: &MonitorInfo) -> Self {
        Self {
            name: Some(monitor.name.clone()),
            manufacturer: monitor.id.manufacturer.clone(),
            product: monitor.id.product,
            connector: monitor.id.connector,
            device_path: monitor.id.device_path.clone(),
            ..Default::default()
        }
    }

    pub(crate) fn id(&self) -> MonitorId {
        MonitorId {
            manufacturer: self.manufacturer.clone(),
            product: self.product,
            connector: self.connector,
            device_path: self.device_path.clone(),
        }
    }

    pub fn spec(&self) -> WallpaperSpec {
        WallpaperSpec {
            image: self.image.clone(),
            scene: self.scene.clone(),
            video: self.video.clone(),
            fit: self.fit,
            focal: self.focal,
            scale: self.scale,
            background: self.background,
        }
    }
}

/// What a monitor shows.
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash)]
pub enum Content {
    /// The picture Windows itself uses.
    #[default]
    WindowsWallpaper,
    Image(PathBuf),
    Scene(PathBuf),
    Video(PathBuf),
}

/// Fully resolved settings for one monitor.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Wallpaper {
    pub content: Content,
    pub fit: FitMode,
    pub focal: FocalPoint,
    pub scale: f32,
    pub background: Color,
    /// Set when the monitor shows its part of a spanned wallpaper: the
    /// content is fitted to the span, not to the monitor.
    pub span: Option<SpanPlacement>,
}

impl Content {
    /// In words, for the studio and the log: "Scene aurora", "Image sky.jpg".
    pub fn describe(&self) -> String {
        let name = |p: &Path| p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| p.display().to_string());
        match self {
            Content::WindowsWallpaper => "Windows wallpaper".into(),
            Content::Image(p) => format!("Image {}", name(p)),
            Content::Scene(p) => format!("Scene {}", name(p)),
            Content::Video(p) => format!("Video {}", name(p)),
        }
    }
}

impl Wallpaper {
    pub fn scene(&self) -> Option<&Path> {
        if let Content::Scene(p) = &self.content { Some(p) } else { None }
    }

    pub fn video(&self) -> Option<&Path> {
        if let Content::Video(p) = &self.content { Some(p) } else { None }
    }
}

impl Config {
    /// Reads and validates `path`.
    pub fn load(path: &Path) -> Result<Config, ConfigError> {
        let text = std::fs::read_to_string(path).map_err(|source| ConfigError::Read { path: path.to_owned(), source })?;
        Self::parse(&text, path)
    }

    /// Like [`load`](Self::load), but leaves relative paths as written, for
    /// editing and saving back.
    pub fn load_for_editing(path: &Path) -> Result<Config, ConfigError> {
        let text = std::fs::read_to_string(path).map_err(|source| ConfigError::Read { path: path.to_owned(), source })?;
        Self::parse_with(&text, path, false)
    }

    /// Parses `text`; `path` is used for messages and relative image paths.
    pub fn parse(text: &str, path: &Path) -> Result<Config, ConfigError> {
        Self::parse_with(text, path, true)
    }

    fn parse_with(text: &str, path: &Path, absolute: bool) -> Result<Config, ConfigError> {
        let mut config: Config = toml::from_str(text).map_err(|e| ConfigError::Parse { path: path.to_owned(), message: e.to_string() })?;
        if !FPS_RANGE.contains(&config.behavior.max_fps) {
            return Err(ConfigError::Parse {
                path: path.to_owned(),
                message: format!("[behavior] max_fps must be between {} and {}", FPS_RANGE.start(), FPS_RANGE.end()),
            });
        }
        if config.format_version > FORMAT_VERSION {
            return Err(ConfigError::TooNew { path: path.to_owned(), found: config.format_version });
        }
        // Migrations from older versions go here; version 1 is the first.
        config.format_version = FORMAT_VERSION;
        config.validate(path)?;
        if absolute && let Some(dir) = path.parent() {
            config.make_paths_absolute(dir);
        }
        Ok(config)
    }

    fn validate(&self, path: &Path) -> Result<(), ConfigError> {
        let err = |message: String| Err(ConfigError::Parse { path: path.to_owned(), message });
        let specs = std::iter::once(&self.wallpaper)
            .cloned()
            .chain(self.groups.iter().map(|g| g.wallpaper.clone()))
            .chain(self.monitors.iter().map(MonitorEntry::spec));
        for spec in specs {
            if [spec.image.is_some(), spec.scene.is_some(), spec.video.is_some()].into_iter().filter(|b| *b).count() > 1 {
                return err("set only one of `image`, `scene` and `video`".into());
            }
            if let Some([x, y]) = spec.focal
                && (!(0.0..=1.0).contains(&x) || !(0.0..=1.0).contains(&y))
            {
                return err(format!("focal must be two numbers between 0 and 1, got [{x}, {y}]"));
            }
            if let Some(s) = spec.scale
                && !(s.is_finite() && s > 0.0)
            {
                return err(format!("scale must be a positive number, got {s}"));
            }
        }
        for (i, g) in self.groups.iter().enumerate() {
            if g.name.is_empty() {
                return err(format!("[[group]] #{} needs a `name`", i + 1));
            }
            if self.groups[..i].iter().any(|o| o.name == g.name) {
                return err(format!("there are two groups named {:?}", g.name));
            }
            if g.mode == GroupMode::Mirror && g.layout.is_some() {
                return err(format!("group {:?}: `layout` is only for `mode = \"span\"`", g.name));
            }
        }
        for (i, m) in self.monitors.iter().enumerate() {
            let label = m.name.clone().unwrap_or_else(|| format!("#{}", i + 1));
            if m.manufacturer.is_empty() && m.device_path.is_empty() {
                return err(format!("[[monitor]] {label} needs `manufacturer` and `product`, or `device_path`"));
            }
            for (field, v) in [("position_mm", m.position_mm), ("size_mm", m.size_mm)] {
                if let Some([x, y]) = v
                    && !(x.is_finite() && y.is_finite())
                {
                    return err(format!("[[monitor]] {label}: {field} must be two numbers"));
                }
            }
            if let Some([w, h]) = m.size_mm
                && !(w > 0.0 && h > 0.0)
            {
                return err(format!("[[monitor]] {label}: size_mm must be positive"));
            }
            let Some(name) = &m.group else { continue };
            let Some(g) = self.groups.iter().find(|g| &g.name == name) else {
                return err(format!("[[monitor]] {label} is in group {name:?}, which is not defined"));
            };
            let spec = m.spec();
            if spec.has_content() {
                return err(format!("[[monitor]] {label} is in group {name:?}; set the wallpaper on the group"));
            }
            if g.mode == GroupMode::Span && spec.has_style() {
                return err(format!("[[monitor]] {label} is in spanned group {name:?}; set fit, focal and scale on the group"));
            }
        }
        Ok(())
    }

    /// A copy whose relative paths are made absolute against `dir`, for
    /// showing what a file edited without resolving them stands for.
    pub fn with_absolute_paths(&self, dir: &Path) -> Config {
        let mut copy = self.clone();
        copy.make_paths_absolute(dir);
        copy
    }

    fn make_paths_absolute(&mut self, dir: &Path) {
        let fix = |p: &mut Option<PathBuf>| {
            if let Some(path) = p.as_mut().filter(|p| p.is_relative()) {
                *path = dir.join(&*path);
            }
        };
        self.wallpaper.paths_mut().into_iter().for_each(fix);
        for g in &mut self.groups {
            g.wallpaper.paths_mut().into_iter().for_each(fix);
        }
        for m in &mut self.monitors {
            [&mut m.image, &mut m.scene, &mut m.video].into_iter().for_each(fix);
        }
    }

    /// Settings for each of `monitors`, in the same order.
    pub fn resolve(&self, monitors: &[MonitorInfo]) -> Vec<Wallpaper> {
        let saved: Vec<MonitorId> = self.monitors.iter().map(MonitorEntry::id).collect();
        let current: Vec<MonitorId> = monitors.iter().map(|m| m.id.clone()).collect();
        let mut per_monitor: Vec<Option<&MonitorEntry>> = vec![None; monitors.len()];
        for (entry, matched) in self.monitors.iter().zip(match_monitors(&saved, &current)) {
            if let Some(i) = matched {
                per_monitor[i] = Some(entry);
            }
        }
        let group_of = |entry: Option<&MonitorEntry>| entry.and_then(|e| self.groups.iter().find(|g| Some(&g.name) == e.group.as_ref()));

        let mut out: Vec<Wallpaper> = per_monitor
            .iter()
            .map(|entry| {
                let spec = match (entry, group_of(*entry)) {
                    (Some(e), Some(g)) => e.spec().over(&g.wallpaper.over(&self.wallpaper)),
                    (Some(e), None) => e.spec().over(&self.wallpaper),
                    (None, _) => self.wallpaper.clone(),
                };
                resolved(spec)
            })
            .collect();

        // Spanned groups: place the connected members in one span.
        for g in self.groups.iter().filter(|g| g.mode == GroupMode::Span) {
            let members: Vec<usize> =
                (0..monitors.len()).filter(|&i| group_of(per_monitor[i]).is_some_and(|mg| mg.name == g.name)).collect();
            if members.len() < 2 {
                continue; // a span of one monitor is that monitor
            }
            let span_members: Vec<SpanMember> = members
                .iter()
                .map(|&i| {
                    let e = per_monitor[i].expect("members have entries");
                    SpanMember {
                        desktop: monitors[i].desktop_rect,
                        physical_mm: e.size_mm.map(Vec2::from).or(monitors[i].physical_mm),
                        position_mm: e.position_mm.map(Vec2::from),
                    }
                })
                .collect();
            let wanted = g.layout.unwrap_or_default();
            let (placements, used) = span::place(&span_members, wanted);
            if used != wanted {
                tracing::warn!("group {:?}: a monitor does not report its size; spanning by desktop pixels instead", g.name);
            }
            for (&i, p) in members.iter().zip(placements) {
                out[i].span = Some(p);
            }
        }
        out
    }
}

fn resolved(spec: WallpaperSpec) -> Wallpaper {
    let content = match (spec.image, spec.scene, spec.video) {
        (Some(p), _, _) => Content::Image(p),
        (_, Some(p), _) => Content::Scene(p),
        (_, _, Some(p)) => Content::Video(p),
        _ => Content::WindowsWallpaper,
    };
    Wallpaper {
        content,
        fit: spec.fit.unwrap_or_default(),
        focal: spec.focal.map(|[x, y]| FocalPoint { x, y }).unwrap_or_default(),
        scale: spec.scale.unwrap_or(1.0),
        background: spec.background.unwrap_or(Color::BLACK),
        span: None,
    }
}

/// The settings file's name, in `%APPDATA%\Walrus`.
pub const FILE_NAME: &str = "settings.toml";

/// Written the first time Walrus starts, so the file documents itself.
pub const DEFAULT_FILE: &str = r##"# Walrus settings. Changes apply when you pick "Reload configuration" in the
# tray menu (or restart Walrus).
format_version = 1

# Defaults for every monitor. Without an `image` or `scene`, Walrus shows the
# picture Windows itself uses as your wallpaper.
[wallpaper]
# image = 'C:\Users\you\Pictures\wallpaper.jpg'   # relative paths: next to this file
# scene = 'C:\Users\you\Walrus\Aurora'            # a folder with scene.json, instead of an image
# video = 'C:\Users\you\Videos\waves.mp4'         # or a video (loops, no sound)
fit = "cover"            # cover | contain | fill | center | tile
focal = [0.5, 0.5]       # point of the image to keep in view when cropping (0..1)
background = "#000000"   # shown around `contain` and `center`

# One table per monitor to give it its own picture. Run
#   walrus-host --list-monitors
# to print ready-made entries for the monitors connected now. Example:
#
# [[monitor]]
# name = "Left, portrait"
# manufacturer = "DEL"
# product = 0x41A2
# connector = 4352
# image = 'C:\Users\you\Pictures\tall.jpg'
# focal = [0.5, 0.3]
#
# Groups show one wallpaper over several monitors. Add `group = "desk"` to
# each monitor's table.
#
# [[group]]
# name = "desk"
# mode = "span"          # span: one picture across all | mirror: the same on each
# layout = "physical"    # span by real size (millimetres) | "desktop": by pixels
# video = 'C:\Users\you\Videos\panorama.mp4'
#
# For `layout = "physical"`, a monitor table may also set
# position_mm = [600, 40]   # top-left corner, to account for bezels and height
# size_mm = [597, 336]      # if the monitor reports a wrong size
#
# When animated wallpapers pause, and how fast they may run:
#
# [behavior]
# pause_on_battery = false        # pause while the PC runs on battery
# pause_on_battery_saver = true   # pause while Windows' battery saver is on
# pause_when_covered = true       # pause while a window covers the wallpaper
# max_fps = 60                    # 5 to 240
#
# The language of the studio and the tray menu (auto follows Windows):
#
# [ui]
# language = "auto"               # auto | english | dutch
#
# Other settings files in the `profiles` folder next to this one take over
# while exactly the monitors they name are connected (see Walrus Studio).
"##;

#[cfg(test)]
mod tests {
    use super::*;
    use glam::Vec2;
    use walrus_core::{RectI, Rotation};

    fn monitor(manufacturer: &str, product: u16, connector: u32, path: &str) -> MonitorInfo {
        MonitorInfo {
            id: MonitorId { manufacturer: manufacturer.into(), product, connector, device_path: path.into() },
            name: format!("{manufacturer}{product}"),
            gdi_name: String::new(),
            desktop_rect: RectI::new(0, 0, 1920, 1080),
            work_rect: RectI::new(0, 0, 1920, 1040),
            dpi: 96,
            refresh_hz: 60.0,
            rotation: Rotation::Identity,
            physical_mm: None,
            primary: false,
        }
    }

    fn image(w: &Wallpaper) -> &Path {
        match &w.content {
            Content::Image(p) => p,
            other => panic!("not an image: {other:?}"),
        }
    }

    #[test]
    fn default_file_parses() {
        let c = Config::parse(DEFAULT_FILE, Path::new("C:/cfg/settings.toml")).unwrap();
        assert_eq!(c.format_version, FORMAT_VERSION);
        assert_eq!(c.wallpaper.fit, Some(FitMode::Cover));
        assert!(c.monitors.is_empty());
    }

    #[test]
    fn empty_file_is_all_defaults() {
        let c = Config::parse("", Path::new("settings.toml")).unwrap();
        let w = c.resolve(&[monitor("DEL", 1, 1, "a")]);
        assert_eq!(
            w[0],
            Wallpaper {
                content: Content::WindowsWallpaper,
                fit: FitMode::Cover,
                focal: FocalPoint::CENTER,
                scale: 1.0,
                background: Color::BLACK,
                span: None
            }
        );
    }

    #[test]
    fn per_monitor_overrides_and_inheritance() {
        let text = r##"
            [wallpaper]
            image = "default.png"
            background = "#202020"
            [[monitor]]
            manufacturer = "DEL"
            product = 0x41A2
            connector = 7
            image = 'C:\pics\tall.jpg'
            focal = [0.5, 0.25]
        "##;
        let c = Config::parse(text, Path::new("C:/cfg/settings.toml")).unwrap();
        let mons = [monitor("IVM", 0x5641, 1, "x"), monitor("DEL", 0x41A2, 7, "y")];
        let w = c.resolve(&mons);
        assert_eq!(image(&w[0]), Path::new("C:/cfg/default.png"));
        assert_eq!(image(&w[1]), Path::new(r"C:\pics\tall.jpg"));
        assert_eq!(w[1].focal, FocalPoint { x: 0.5, y: 0.25 });
        // Inherited from [wallpaper].
        assert_eq!(w[1].background, Color::parse_hex("#202020").unwrap());
        assert_eq!(w[0].focal, FocalPoint::CENTER);
    }

    #[test]
    fn a_monitor_image_replaces_a_default_scene() {
        let text = r#"
            [wallpaper]
            scene = "aurora"
            [[monitor]]
            manufacturer = "DEL"
            product = 1
            image = "still.png"
        "#;
        let c = Config::parse(text, Path::new("/cfg/settings.toml")).unwrap();
        let w = c.resolve(&[monitor("DEL", 1, 0, "a"), monitor("IVM", 2, 0, "b")]);
        assert!(image(&w[0]).ends_with("still.png"));
        assert!(w[1].scene().unwrap().ends_with("aurora"));
    }

    #[test]
    fn identical_monitors_are_told_apart_by_connector() {
        let text = r#"
            [[monitor]]
            manufacturer = "DEL"
            product = 1
            connector = 2
            image = "b.png"
            [[monitor]]
            manufacturer = "DEL"
            product = 1
            connector = 1
            image = "a.png"
        "#;
        let c = Config::parse(text, Path::new("/cfg/settings.toml")).unwrap();
        let w = c.resolve(&[monitor("DEL", 1, 1, "p1"), monitor("DEL", 1, 2, "p2")]);
        assert!(image(&w[0]).ends_with("a.png"));
        assert!(image(&w[1]).ends_with("b.png"));
    }

    #[test]
    fn rejects_bad_values_and_typos() {
        for bad in [
            "[wallpaper]\nfocal = [2.0, 0.5]",
            "[wallpaper]\nscale = 0",
            "[wallpaper]\nfit = \"zoom\"",
            "[wallpaper]\nimgae = \"x.png\"",
            "[[monitor]]\nimage = \"x.png\"",
            "[wallpaper]\nimage = \"x.png\"\nscene = \"s\"",
            "format_version = 99",
            "[wallpaper]\nvideo = \"x.mp4\"\nscene = \"s\"",
            // Groups: unknown group, content on a member, style on a span member,
            // layout on a mirror, unknown mode.
            "[[monitor]]\nmanufacturer = \"A\"\ngroup = \"g\"",
            "[[group]]\nname = \"g\"\nmode = \"mirror\"\n[[monitor]]\nmanufacturer = \"A\"\ngroup = \"g\"\nimage = \"x.png\"",
            "[[group]]\nname = \"g\"\nmode = \"span\"\n[[monitor]]\nmanufacturer = \"A\"\ngroup = \"g\"\nfit = \"contain\"",
            "[[group]]\nname = \"g\"\nmode = \"mirror\"\nlayout = \"physical\"",
            "[[group]]\nname = \"g\"\nmode = \"zoom\"",
        ] {
            assert!(Config::parse(bad, Path::new("settings.toml")).is_err(), "accepted: {bad}");
        }
    }

    #[test]
    fn spanned_group_places_its_monitors() {
        let text = r#"
            [wallpaper]
            image = "default.png"
            [[group]]
            name = "desk"
            mode = "span"
            video = "pano.mp4"
            fit = "contain"
            [[monitor]]
            manufacturer = "DEL"
            product = 1
            group = "desk"
            [[monitor]]
            manufacturer = "DEL"
            product = 2
            group = "desk"
        "#;
        let c = Config::parse(text, Path::new("/cfg/settings.toml")).unwrap();
        let mut right = monitor("DEL", 2, 0, "b");
        right.desktop_rect = RectI::new(1920, 0, 1920, 1080);
        let w = c.resolve(&[monitor("DEL", 1, 0, "a"), right, monitor("IVM", 3, 0, "c")]);
        assert!(w[0].video().unwrap().ends_with("pano.mp4") && w[1].video() == w[0].video());
        assert_eq!(w[0].fit, FitMode::Contain);
        let (a, b) = (w[0].span.unwrap(), w[1].span.unwrap());
        assert_eq!(a.span, Vec2::new(3840.0, 1080.0));
        assert_eq!(b.rect.x, 1920.0);
        // Not in the group: the defaults, not spanned.
        assert!(image(&w[2]).ends_with("default.png") && w[2].span.is_none());
        // With one member connected there is nothing to span.
        let w = c.resolve(&[monitor("DEL", 1, 0, "a")]);
        assert!(w[0].span.is_none() && w[0].video().is_some());
    }

    #[test]
    fn mirrored_members_may_fit_differently() {
        let text = r#"
            [[group]]
            name = "same"
            mode = "mirror"
            scene = "aurora"
            [[monitor]]
            manufacturer = "DEL"
            product = 1
            group = "same"
            focal = [0.2, 0.5]
        "#;
        let c = Config::parse(text, Path::new("/cfg/settings.toml")).unwrap();
        let w = c.resolve(&[monitor("DEL", 1, 0, "a")]);
        assert!(w[0].scene().unwrap().ends_with("aurora"));
        assert_eq!(w[0].focal, FocalPoint { x: 0.2, y: 0.5 });
        assert!(w[0].span.is_none());
    }

    #[test]
    fn list_entry_round_trips() {
        let m = monitor("DEL", 0x41A2, 4352, r"\\?\DISPLAY#DEL41A2#5&1");
        let c = Config { monitors: vec![MonitorEntry::for_monitor(&m)], ..Default::default() };
        let text = toml::to_string(&c).unwrap();
        let back = Config::parse(&text, Path::new("settings.toml")).unwrap();
        assert_eq!(back.monitors, c.monitors);
        assert_eq!(back.resolve(std::slice::from_ref(&m)).len(), 1);
    }
}
