//! The host's settings file (`%APPDATA%\Walrus\settings.toml`).
//!
//! Which image or scene each monitor shows and how it is fitted. Monitors are
//! matched by identity (see [`walrus_core::MonitorId`]), so an entry follows
//! its monitor across reboots, port changes and re-plugging. Monitors without
//! an entry use the `[wallpaper]` defaults.

use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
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
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Config {
    #[serde(default = "format_version")]
    pub format_version: u32,
    /// Defaults for every monitor.
    #[serde(default)]
    pub wallpaper: WallpaperSpec,
    /// Per-monitor overrides.
    #[serde(default, rename = "monitor", skip_serializing_if = "Vec::is_empty")]
    pub monitors: Vec<MonitorEntry>,
}

fn format_version() -> u32 {
    FORMAT_VERSION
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
        let own_content = self.image.is_some() || self.scene.is_some();
        let content = if own_content { self } else { base };
        WallpaperSpec {
            image: content.image.clone(),
            scene: content.scene.clone(),
            fit: self.fit.or(base.fit),
            focal: self.focal.or(base.focal),
            scale: self.scale.or(base.scale),
            background: self.background.or(base.background),
        }
    }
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

    #[serde(skip_serializing_if = "Option::is_none")]
    pub image: Option<PathBuf>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub scene: Option<PathBuf>,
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

    fn id(&self) -> MonitorId {
        MonitorId {
            manufacturer: self.manufacturer.clone(),
            product: self.product,
            connector: self.connector,
            device_path: self.device_path.clone(),
        }
    }

    fn spec(&self) -> WallpaperSpec {
        WallpaperSpec {
            image: self.image.clone(),
            scene: self.scene.clone(),
            fit: self.fit,
            focal: self.focal,
            scale: self.scale,
            background: self.background,
        }
    }
}

/// Fully resolved settings for one monitor.
#[derive(Clone, Debug, PartialEq)]
pub struct Wallpaper {
    /// `None` (and no scene): use the Windows wallpaper.
    pub image: Option<PathBuf>,
    /// A scene to show instead of an image.
    pub scene: Option<PathBuf>,
    pub fit: FitMode,
    pub focal: FocalPoint,
    pub scale: f32,
    pub background: Color,
}

impl Config {
    /// Reads and validates `path`.
    pub fn load(path: &Path) -> Result<Config, ConfigError> {
        let text = std::fs::read_to_string(path).map_err(|source| ConfigError::Read { path: path.to_owned(), source })?;
        Self::parse(&text, path)
    }

    /// Parses `text`; `path` is used for messages and relative image paths.
    pub fn parse(text: &str, path: &Path) -> Result<Config, ConfigError> {
        let mut config: Config = toml::from_str(text).map_err(|e| ConfigError::Parse { path: path.to_owned(), message: e.to_string() })?;
        if config.format_version > FORMAT_VERSION {
            return Err(ConfigError::TooNew { path: path.to_owned(), found: config.format_version });
        }
        // Migrations from older versions go here; version 1 is the first.
        config.format_version = FORMAT_VERSION;
        config.validate(path)?;
        if let Some(dir) = path.parent() {
            config.make_paths_absolute(dir);
        }
        Ok(config)
    }

    fn validate(&self, path: &Path) -> Result<(), ConfigError> {
        let err = |message: String| Err(ConfigError::Parse { path: path.to_owned(), message });
        let specs = std::iter::once(&self.wallpaper).cloned().chain(self.monitors.iter().map(MonitorEntry::spec));
        for spec in specs {
            if spec.image.is_some() && spec.scene.is_some() {
                return err("set either `image` or `scene`, not both".into());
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
        for (i, m) in self.monitors.iter().enumerate() {
            if m.manufacturer.is_empty() && m.device_path.is_empty() {
                return err(format!("[[monitor]] #{} needs `manufacturer` and `product`, or `device_path`", i + 1));
            }
        }
        Ok(())
    }

    fn make_paths_absolute(&mut self, dir: &Path) {
        let fix = |p: &mut Option<PathBuf>| {
            if let Some(path) = p.as_mut().filter(|p| p.is_relative()) {
                *path = dir.join(&*path);
            }
        };
        fix(&mut self.wallpaper.image);
        fix(&mut self.wallpaper.scene);
        for m in &mut self.monitors {
            fix(&mut m.image);
            fix(&mut m.scene);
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
        per_monitor
            .into_iter()
            .map(|entry| {
                let spec = entry.map(|e| e.spec().over(&self.wallpaper)).unwrap_or_else(|| self.wallpaper.clone());
                Wallpaper {
                    image: spec.image,
                    scene: spec.scene,
                    fit: spec.fit.unwrap_or_default(),
                    focal: spec.focal.map(|[x, y]| FocalPoint { x, y }).unwrap_or_default(),
                    scale: spec.scale.unwrap_or(1.0),
                    background: spec.background.unwrap_or(Color::BLACK),
                }
            })
            .collect()
    }
}

/// Written the first time Walrus starts, so the file documents itself.
pub const DEFAULT_FILE: &str = r##"# Walrus settings. Changes apply when you pick "Reload configuration" in the
# tray menu (or restart Walrus).
format_version = 1

# Defaults for every monitor. Without an `image` or `scene`, Walrus shows the
# picture Windows itself uses as your wallpaper.
[wallpaper]
# image = 'C:\Users\you\Pictures\wallpaper.jpg'   # relative paths: next to this file
# scene = 'C:\Users\you\Walrus\Aurora'            # a folder with scene.json, instead of an image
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
"##;

#[cfg(test)]
mod tests {
    use super::*;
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
            Wallpaper { image: None, scene: None, fit: FitMode::Cover, focal: FocalPoint::CENTER, scale: 1.0, background: Color::BLACK }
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
        assert_eq!(w[0].image.as_deref(), Some(Path::new("C:/cfg/default.png")));
        assert_eq!(w[1].image.as_deref(), Some(Path::new(r"C:\pics\tall.jpg")));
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
        assert!(w[0].scene.is_none() && w[0].image.as_ref().unwrap().ends_with("still.png"));
        assert!(w[1].image.is_none() && w[1].scene.as_ref().unwrap().ends_with("aurora"));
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
        assert!(w[0].image.as_ref().unwrap().ends_with("a.png"));
        assert!(w[1].image.as_ref().unwrap().ends_with("b.png"));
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
        ] {
            assert!(Config::parse(bad, Path::new("settings.toml")).is_err(), "accepted: {bad}");
        }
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
