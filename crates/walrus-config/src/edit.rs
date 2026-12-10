//! Editing a [`Config`] the way the studio does, and saving it.
//!
//! The studio changes what a monitor or group shows, how it is fitted, who
//! belongs to which group and how monitors sit on the desk. These functions
//! keep the file valid (`validate` still passes) so the host never has to
//! cope with a half-edited settings file.

use crate::{Behavior, Config, ConfigError, FPS_RANGE, GroupEntry, GroupMode, MonitorEntry, WallpaperSpec};
use std::path::{Path, PathBuf};
use walrus_core::span::SpanLayout;
use walrus_core::{Color, FitMode, MonitorId, MonitorInfo, match_monitors};

/// What an edit applies to.
#[derive(Clone, Debug, PartialEq)]
pub enum Target {
    /// The defaults every monitor inherits.
    Everywhere,
    /// One monitor (an entry is added if it has none).
    Monitor(MonitorInfo),
    /// A group, by name.
    Group(String),
}

/// What to show.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Source {
    Image(PathBuf),
    Scene(PathBuf),
    Video(PathBuf),
}

/// How to fit it; `None` leaves the setting as it is.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Style {
    pub fit: Option<FitMode>,
    pub focal: Option<[f32; 2]>,
    pub scale: Option<f32>,
    pub background: Option<Color>,
}

/// First line the studio writes. A file without it was written by hand, and
/// is kept as `settings.toml.bak` before the studio replaces it.
pub const STUDIO_MARK: &str = "# Written by Walrus Studio. Edit it here or by hand; the studio keeps your changes.";

impl Config {
    /// Shows `source` for `target`, or, with `None`, clears what the target
    /// sets itself (a monitor then inherits; the defaults show Windows' own
    /// wallpaper).
    pub fn set_source(&mut self, target: &Target, source: Option<Source>) -> Result<(), String> {
        self.edit_spec(target, |spec| {
            spec.image = None;
            spec.scene = None;
            spec.video = None;
            match source {
                Some(Source::Image(p)) => spec.image = Some(p),
                Some(Source::Scene(p)) => spec.scene = Some(p),
                Some(Source::Video(p)) => spec.video = Some(p),
                None => {}
            }
        })
    }

    /// What the target sets itself (empty fields are inherited).
    pub fn spec_of(&self, target: &Target) -> WallpaperSpec {
        match target {
            Target::Everywhere => self.wallpaper.clone(),
            Target::Group(name) => self.groups.iter().find(|g| &g.name == name).map(|g| g.wallpaper.clone()).unwrap_or_default(),
            Target::Monitor(m) => self.entry_of(m).map(MonitorEntry::spec).unwrap_or_default(),
        }
    }

    /// Sets the fit options that are `Some`.
    pub fn set_style(&mut self, target: &Target, style: Style) -> Result<(), String> {
        self.edit_spec(target, |spec| {
            spec.fit = style.fit.or(spec.fit);
            spec.focal = style.focal.or(spec.focal);
            spec.scale = style.scale.or(spec.scale);
            spec.background = style.background.or(spec.background);
        })
    }

    /// Forgets the fit options a target sets itself.
    pub fn clear_style(&mut self, target: &Target) -> Result<(), String> {
        self.edit_spec(target, |spec| {
            spec.fit = None;
            spec.focal = None;
            spec.scale = None;
        })
    }

    /// Applies `f` to the target's wallpaper fields. Monitors in a group
    /// take their picture and fit from the group, so for them this fails.
    fn edit_spec(&mut self, target: &Target, f: impl FnOnce(&mut WallpaperSpec)) -> Result<(), String> {
        match target {
            Target::Everywhere => f(&mut self.wallpaper),
            Target::Group(name) => {
                let g = self.groups.iter_mut().find(|g| &g.name == name).ok_or_else(|| format!("there is no group {name:?}"))?;
                f(&mut g.wallpaper);
            }
            Target::Monitor(m) => {
                let entry = self.entry_for(m);
                if let Some(group) = &entry.group {
                    return Err(format!("{} is in group {group:?}; change the group instead", m.name));
                }
                let mut spec = entry.spec();
                f(&mut spec);
                entry.image = spec.image;
                entry.scene = spec.scene;
                entry.video = spec.video;
                entry.fit = spec.fit;
                entry.focal = spec.focal;
                entry.scale = spec.scale;
                entry.background = spec.background;
                self.prune_monitors();
            }
        }
        Ok(())
    }

    /// The entry for `m`, created if there is none.
    pub fn entry_for(&mut self, m: &MonitorInfo) -> &mut MonitorEntry {
        let saved: Vec<MonitorId> = self.monitors.iter().map(MonitorEntry::id).collect();
        let found = match_monitors(&saved, std::slice::from_ref(&m.id)).iter().position(|r| *r == Some(0));
        let i = found.unwrap_or_else(|| {
            self.monitors.push(MonitorEntry::for_monitor(m));
            self.monitors.len() - 1
        });
        &mut self.monitors[i]
    }

    /// The entry that matches `m`, if the file has one.
    pub fn entry_of(&self, m: &MonitorInfo) -> Option<&MonitorEntry> {
        let saved: Vec<MonitorId> = self.monitors.iter().map(MonitorEntry::id).collect();
        let i = match_monitors(&saved, std::slice::from_ref(&m.id)).iter().position(|r| *r == Some(0))?;
        self.monitors.get(i)
    }

    /// Adds an empty group.
    pub fn add_group(&mut self, name: &str, mode: GroupMode) -> Result<(), String> {
        let name = name.trim();
        if name.is_empty() {
            return Err("a group needs a name".into());
        }
        if self.groups.iter().any(|g| g.name == name) {
            return Err(format!("there is already a group named {name:?}"));
        }
        let layout = (mode == GroupMode::Span).then(SpanLayout::default);
        self.groups.push(GroupEntry { name: name.to_owned(), mode, layout, wallpaper: WallpaperSpec::default() });
        Ok(())
    }

    /// Removes a group; its monitors become ordinary monitors again.
    pub fn remove_group(&mut self, name: &str) {
        self.groups.retain(|g| g.name != name);
        for m in &mut self.monitors {
            if m.group.as_deref() == Some(name) {
                m.group = None;
                m.position_mm = None;
            }
        }
        self.prune_monitors();
    }

    /// Puts `m` in a group, or, with `None`, takes it out. The picture and
    /// fit the monitor set itself are dropped, as the group's apply.
    pub fn set_group(&mut self, m: &MonitorInfo, group: Option<&str>) -> Result<(), String> {
        if let Some(name) = group {
            let mode = self.groups.iter().find(|g| g.name == name).ok_or_else(|| format!("there is no group {name:?}"))?.mode;
            let entry = self.entry_for(m);
            entry.group = Some(name.to_owned());
            entry.image = None;
            entry.scene = None;
            entry.video = None;
            if mode == GroupMode::Span {
                entry.fit = None;
                entry.focal = None;
                entry.scale = None;
            }
        } else {
            let entry = self.entry_for(m);
            entry.group = None;
            entry.position_mm = None;
        }
        self.prune_monitors();
        Ok(())
    }

    /// Changes how a group shows its wallpaper. Switching to `Mirror` drops
    /// the span layout and the members' own positions.
    pub fn set_group_mode(&mut self, name: &str, mode: GroupMode) -> Result<(), String> {
        let g = self.groups.iter_mut().find(|g| g.name == name).ok_or_else(|| format!("there is no group {name:?}"))?;
        g.mode = mode;
        match mode {
            GroupMode::Span => g.layout = g.layout.or(Some(SpanLayout::default())),
            GroupMode::Mirror => g.layout = None,
        }
        if mode == GroupMode::Span {
            for m in self.monitors.iter_mut().filter(|m| m.group.as_deref() == Some(name)) {
                m.fit = None;
                m.focal = None;
                m.scale = None;
            }
        }
        Ok(())
    }

    /// How a spanned group lines its monitors up.
    pub fn set_group_layout(&mut self, name: &str, layout: SpanLayout) -> Result<(), String> {
        let g = self.groups.iter_mut().find(|g| g.name == name).ok_or_else(|| format!("there is no group {name:?}"))?;
        if g.mode != GroupMode::Span {
            return Err("only spanned groups have a layout".into());
        }
        g.layout = Some(layout);
        Ok(())
    }

    /// Where `m`'s top-left corner sits on the desk, for physical spans.
    pub fn set_position_mm(&mut self, m: &MonitorInfo, position: Option<[f32; 2]>) {
        self.entry_for(m).position_mm = position;
        self.prune_monitors();
    }

    /// The visible size to use when a monitor reports a wrong one.
    pub fn set_size_mm(&mut self, m: &MonitorInfo, size: Option<[f32; 2]>) {
        self.entry_for(m).size_mm = size;
        self.prune_monitors();
    }

    pub fn set_behavior(&mut self, behavior: Behavior) -> Result<(), String> {
        if !FPS_RANGE.contains(&behavior.max_fps) {
            return Err(format!("the frame rate limit must be between {} and {}", FPS_RANGE.start(), FPS_RANGE.end()));
        }
        self.behavior = behavior;
        Ok(())
    }

    pub fn set_language(&mut self, language: walrus_i18n::Language) {
        self.ui.language = language;
    }

    /// Drops entries that say nothing (a monitor that was only touched).
    fn prune_monitors(&mut self) {
        self.monitors
            .retain(|m| m.group.is_some() || m.spec() != WallpaperSpec::default() || m.position_mm.is_some() || m.size_mm.is_some());
    }

    /// The text of the file, with the studio's mark on top.
    pub fn to_toml(&self) -> String {
        let body = toml::to_string_pretty(self).expect("settings serialize");
        format!("{STUDIO_MARK}\n{body}")
    }

    /// Writes the file atomically (a temporary file, then a rename), so the
    /// host never reads half of it. A file the studio did not write is kept
    /// as `<name>.bak` first, because saving drops its comments.
    pub fn save(&self, path: &Path) -> Result<(), ConfigError> {
        let io = |source| ConfigError::Read { path: path.to_owned(), source };
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir).map_err(io)?;
        }
        if let Ok(old) = std::fs::read_to_string(path)
            && !old.starts_with(STUDIO_MARK)
        {
            let mut backup = path.as_os_str().to_owned();
            backup.push(".bak");
            std::fs::write(&backup, old).map_err(io)?;
        }
        let mut temp = path.as_os_str().to_owned();
        temp.push(".tmp");
        std::fs::write(&temp, self.to_toml()).map_err(io)?;
        std::fs::rename(&temp, path).map_err(io)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use walrus_core::{RectI, Rotation};

    fn monitor(name: &str, manufacturer: &str, product: u16, connector: u32) -> MonitorInfo {
        MonitorInfo {
            id: MonitorId {
                manufacturer: manufacturer.into(),
                product,
                connector,
                device_path: format!("path-{manufacturer}-{connector}"),
            },
            name: name.into(),
            gdi_name: String::new(),
            desktop_rect: RectI { x: 0, y: 0, width: 1920, height: 1080 },
            work_rect: RectI { x: 0, y: 0, width: 1920, height: 1040 },
            dpi: 96,
            refresh_hz: 60.0,
            rotation: Rotation::Identity,
            physical_mm: None,
            primary: false,
        }
    }

    fn reparse(c: &Config) -> Config {
        Config::parse(&c.to_toml(), Path::new("/x/settings.toml")).unwrap_or_else(|e| panic!("{e}\n{}", c.to_toml()))
    }

    #[test]
    fn edits_keep_the_file_valid_and_round_trip() {
        let (a, b) = (monitor("Left", "DEL", 1, 0), monitor("Right", "IVM", 2, 0));
        let mut c = Config::default();
        c.set_source(&Target::Everywhere, Some(Source::Scene("/s/aurora".into()))).unwrap();
        c.set_source(&Target::Monitor(a.clone()), Some(Source::Image("/p/a.png".into()))).unwrap();
        c.set_style(&Target::Monitor(a.clone()), Style { fit: Some(FitMode::Contain), focal: Some([0.2, 0.7]), ..Default::default() })
            .unwrap();
        c.add_group("desk", GroupMode::Span).unwrap();
        c.set_group(&b, Some("desk")).unwrap();
        c.set_source(&Target::Group("desk".into()), Some(Source::Video("/v/w.mp4".into()))).unwrap();
        c.set_position_mm(&b, Some([600.0, 40.0]));
        c.set_behavior(Behavior { pause_on_battery: true, max_fps: 30, ..Default::default() }).unwrap();
        assert_eq!(reparse(&c), c);

        // A monitor in a group cannot get its own picture.
        assert!(c.set_source(&Target::Monitor(b.clone()), Some(Source::Image("/p/b.png".into()))).is_err());
        // Taking the monitor out of the group drops the entry that said nothing else.
        c.set_group(&b, None).unwrap();
        assert!(c.entry_of(&b).is_none());
        assert_eq!(reparse(&c), c);
    }

    #[test]
    fn resolving_what_was_edited_gives_what_was_asked() {
        let (a, b) = (monitor("Left", "DEL", 1, 0), monitor("Right", "IVM", 2, 0));
        let mut c = Config::default();
        c.set_source(&Target::Everywhere, Some(Source::Image("/p/all.png".into()))).unwrap();
        c.set_source(&Target::Monitor(b.clone()), Some(Source::Scene("/s/clock".into()))).unwrap();
        let w = reparse(&c).resolve(&[a, b]);
        assert!(
            matches!(&w[0].content, crate::Content::Image(p) if p.ends_with("all.png")),
            "{:?}
{}",
            w[0],
            c.to_toml()
        );
        assert!(w[1].scene().is_some_and(|p| p.ends_with("clock")));
        // Clearing a monitor's own picture makes it inherit again.
        let b = monitor("Right", "IVM", 2, 0);
        c.set_source(&Target::Monitor(b), None).unwrap();
        assert!(c.monitors.is_empty(), "an entry that says nothing is not kept: {:?}", c.monitors);
    }

    #[test]
    fn groups_validate_and_release_their_monitors() {
        let a = monitor("Left", "DEL", 1, 0);
        let mut c = Config::default();
        assert!(c.add_group("", GroupMode::Span).is_err());
        c.add_group("desk", GroupMode::Mirror).unwrap();
        assert!(c.add_group("desk", GroupMode::Span).is_err(), "names are unique");
        c.set_group(&a, Some("desk")).unwrap();
        assert!(c.set_group(&a, Some("nope")).is_err());
        assert!(c.set_group_layout("desk", SpanLayout::Physical).is_err(), "mirrors have no layout");
        c.set_group_mode("desk", GroupMode::Span).unwrap();
        c.set_group_layout("desk", SpanLayout::Physical).unwrap();
        assert_eq!(reparse(&c), c);
        c.remove_group("desk");
        assert!(c.groups.is_empty() && c.monitors.is_empty());
    }

    #[test]
    fn saving_is_atomic_and_keeps_a_hand_written_file() {
        let dir = std::env::temp_dir().join(format!("walrus-config-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("settings.toml");
        std::fs::write(&file, "# my notes\nformat_version = 1\n[wallpaper]\nfit = \"fill\"\n").unwrap();
        let mut c = Config::load_for_editing(&file).unwrap();
        c.set_style(&Target::Everywhere, Style { fit: Some(FitMode::Cover), ..Default::default() }).unwrap();
        c.save(&file).unwrap();
        assert!(std::fs::read_to_string(dir.join("settings.toml.bak")).unwrap().contains("my notes"));
        assert!(std::fs::read_to_string(&file).unwrap().starts_with(STUDIO_MARK));
        assert!(!dir.join("settings.toml.tmp").exists());
        // A second save does not overwrite the backup with the studio's own text.
        c.save(&file).unwrap();
        assert!(std::fs::read_to_string(dir.join("settings.toml.bak")).unwrap().contains("my notes"));
        assert_eq!(Config::load_for_editing(&file).unwrap(), c);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_language_is_saved_only_when_it_is_not_the_default() {
        use walrus_i18n::Language;
        assert!(!Config::default().to_toml().contains("[ui]"));
        let mut c = Config::default();
        c.set_language(Language::Dutch);
        let text = c.to_toml();
        assert!(text.contains("[ui]") && text.contains("language = \"dutch\""), "{text}");
        assert_eq!(Config::parse(&text, Path::new("/x")).unwrap().ui.language, Language::Dutch);
        assert!(Config::parse("[ui]
language = \"klingon\"
", Path::new("/x")).is_err());
    }

    #[test]
    fn behavior_limits_are_checked_on_load_and_edit() {
        assert!(Config::parse("[behavior]\nmax_fps = 2\n", Path::new("/x")).is_err());
        assert!(Config::parse("[behavior]\nmax_fps = 30\npause_on_battery = true\n", Path::new("/x")).is_ok());
        assert!(Config::default().set_behavior(Behavior { max_fps: 500, ..Default::default() }).is_err());
        // Default behaviour is not written out.
        assert!(!Config::default().to_toml().contains("behavior"));
    }
}
