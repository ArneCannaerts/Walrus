//! Widget designs: clocks, a date tile, a weather card and a system monitor,
//! built out of ordinary scene nodes.
//!
//! A design is a function from a [`Spec`] (which design, how big, which
//! colours and options) to a group of nodes whose text templates and property
//! bindings read data sources (see [`walrus_scene::bind`]). Nothing here is
//! special to the renderer or the host: the result is a subtree the studio can
//! insert ([`insert`]), the user can then take apart, restyle and animate like
//! any other layers, and it costs nothing to keep in a scene file.
//!
//! Every design is laid out around the origin of its group, `size` canvas
//! units wide, and placed by the group's position.

use glam::Vec2;
use walrus_core::{Animatable, Color};
use walrus_scene::bind::{Binding, Mapping, Provider, SourceDecl, Target, Units};
use walrus_scene::command::Command;
use walrus_scene::document::{Content, Mask, MaskSource, Node, NodeId, SceneDocument, TextAlign, Transform};
use walrus_scene::snapshot::{GradientKind, MaskMode, MaskShape};

/// One city of a world clock.
#[derive(Clone, Debug, PartialEq)]
pub struct City {
    /// What the row shows.
    pub label: String,
    /// An IANA zone name, e.g. `Europe/Brussels`.
    pub zone: String,
}

impl City {
    pub fn new(label: &str, zone: &str) -> Self {
        Self { label: label.to_owned(), zone: zone.to_owned() }
    }
}

/// Which widget to build, with the options only it has.
#[derive(Clone, Debug, PartialEq)]
pub enum Design {
    /// Large digits, optionally with seconds and a line for the date.
    Digital { seconds: bool, date: bool },
    /// A dial with three hands; `smooth` moves the second hand continuously
    /// instead of once a second.
    Analog { smooth: bool, numerals: bool },
    /// Hours above minutes in heavy type, with the date under them.
    Stacked,
    /// Three rings that fill as the hour, minute and second advance.
    Rings { smooth: bool },
    /// One row per city.
    World { cities: Vec<City> },
    /// A calendar tile: month, day of the month and weekday.
    DateTile,
    /// Current weather of a city.
    Weather { city: String, units: Units },
    /// Processor, memory and network.
    System,
}

impl Design {
    /// The designs in the order a widget browser lists them, with their
    /// default options.
    pub fn catalogue() -> Vec<Design> {
        vec![
            Design::Digital { seconds: false, date: true },
            Design::Analog { smooth: false, numerals: false },
            Design::Stacked,
            Design::Rings { smooth: false },
            Design::World {
                cities: vec![
                    City::new("Brussels", "Europe/Brussels"),
                    City::new("New York", "America/New_York"),
                    City::new("Tokyo", "Asia/Tokyo"),
                ],
            },
            Design::DateTile,
            Design::Weather { city: "Brussels".into(), units: Units::Metric },
            Design::System,
        ]
    }

    pub fn name(&self) -> &'static str {
        match self {
            Design::Digital { .. } => "Digital clock",
            Design::Analog { .. } => "Analog clock",
            Design::Stacked => "Stacked clock",
            Design::Rings { .. } => "Ring clock",
            Design::World { .. } => "World clock",
            Design::DateTile => "Date tile",
            Design::Weather { .. } => "Weather",
            Design::System => "System monitor",
        }
    }

    /// Whether the design shows a time (and so has a zone option).
    pub fn is_clock(&self) -> bool {
        matches!(self, Design::Digital { .. } | Design::Analog { .. } | Design::Stacked | Design::Rings { .. } | Design::DateTile)
    }

    /// The width a design looks right at, in canvas units, before scaling.
    pub fn default_size(&self) -> f32 {
        match self {
            Design::Digital { .. } => 480.0,
            Design::Analog { .. } | Design::Rings { .. } => 360.0,
            Design::Stacked => 320.0,
            Design::World { .. } => 420.0,
            Design::DateTile => 200.0,
            Design::Weather { .. } => 420.0,
            Design::System => 380.0,
        }
    }
}

/// Colours, type and time options shared by the designs.
#[derive(Clone, Debug, PartialEq)]
pub struct Style {
    /// Main colour of text, hands and dial.
    pub color: Color,
    /// The second hand, rings, month band, bars.
    pub accent: Color,
    pub family: String,
    /// 100 to 900.
    pub weight: u16,
    /// 12-hour digits (analog dials are always 12-hour).
    pub hour12: bool,
    /// Time zone of single-clock designs; the local zone when absent.
    pub zone: Option<String>,
    /// Language of weekday and month names; the user's when absent.
    pub locale: Option<String>,
}

impl Default for Style {
    fn default() -> Self {
        Self {
            color: hex("#f2f4f8"),
            accent: hex("#4cc9f0"),
            family: "sans-serif".into(),
            weight: 400,
            hour12: false,
            zone: None,
            locale: None,
        }
    }
}

/// What to build.
#[derive(Clone, Debug, PartialEq)]
pub struct Spec {
    pub design: Design,
    /// Overall width (diameter for dials) in canvas units.
    pub size: f32,
    pub style: Style,
}

impl Spec {
    pub fn new(design: Design) -> Self {
        let size = design.default_size();
        Self { design, size, style: Style::default() }
    }
}

/// A built widget: a subtree (its root group first) and the sources it needs.
#[derive(Clone, Debug, PartialEq)]
pub struct Widget {
    pub nodes: Vec<Node>,
    /// The scene's whole source list afterwards: the old sources, plus any
    /// the widget needed that the scene did not have yet.
    pub sources: Vec<SourceDecl>,
}

/// The command that adds the widget to the top of `doc`, centred on `at`.
/// Sources and nodes go in as one undo step.
pub fn insert(spec: &Spec, doc: &SceneDocument, at: Vec2) -> Command {
    let mut widget = build(spec, doc);
    widget.nodes[0].transform.position = at.into();
    let mut steps = Vec::new();
    if widget.sources != doc.sources {
        steps.push(Command::SetSources(widget.sources));
    }
    steps.push(Command::Insert { parent: None, index: doc.root.len(), nodes: widget.nodes });
    Command::Batch(steps)
}

/// Builds the widget for adding to `doc` (ids and source names are chosen so
/// that they do not clash with what `doc` has).
pub fn build(spec: &Spec, doc: &SceneDocument) -> Widget {
    let mut b = Builder { next: doc.next_node_id().0, nodes: Vec::new(), sources: doc.sources.clone(), style: &spec.style };
    let size = spec.size.max(8.0);
    let root = match &spec.design {
        Design::Digital { seconds, date } => digital(&mut b, size, *seconds, *date),
        Design::Analog { smooth, numerals } => analog(&mut b, size, *smooth, *numerals),
        Design::Stacked => stacked(&mut b, size),
        Design::Rings { smooth } => rings(&mut b, size, *smooth),
        Design::World { cities } => world(&mut b, size, cities),
        Design::DateTile => date_tile(&mut b, size),
        Design::Weather { city, units } => weather(&mut b, size, city, *units),
        Design::System => system(&mut b, size),
    };
    let mut nodes = b.nodes;
    nodes.insert(0, root);
    Widget { nodes, sources: b.sources }
}

// ---------------------------------------------------------------------------
// Building blocks

fn hex(s: &str) -> Color {
    Color::parse_hex(s).expect("design colours are valid hex")
}

fn alpha(c: Color, a: f32) -> Color {
    Color { a: c.a * a, ..c }
}

struct Builder<'a> {
    next: u32,
    nodes: Vec<Node>,
    sources: Vec<SourceDecl>,
    style: &'a Style,
}

impl Builder<'_> {
    /// A node with a fresh id; not part of the widget until [`Self::add`].
    fn node(&mut self, name: &str, content: Content) -> Node {
        let mut n = Node::new(NodeId(self.next), content);
        self.next += 1;
        n.name = name.to_owned();
        n
    }

    fn add(&mut self, node: Node) -> NodeId {
        let id = node.id;
        self.nodes.push(node);
        id
    }

    /// Wraps already added children in a group (not added itself, so that it
    /// can be the root or be added by the caller).
    fn group(&mut self, name: &str, children: Vec<NodeId>) -> Node {
        self.node(name, Content::Group { children })
    }

    fn solid(&mut self, name: &str, size: Vec2, color: Color, at: Vec2) -> Node {
        let mut n = self.node(name, Content::Solid { size, color: color.into() });
        n.transform.position = at.into();
        n
    }

    #[allow(clippy::too_many_arguments)]
    fn text(&mut self, name: &str, text: &str, size: f32, color: Color, weight: u16, align: TextAlign, at: Vec2, anchor: Vec2) -> Node {
        let family = self.style.family.clone();
        let mut n = self.node(
            name,
            Content::Text {
                text: text.to_owned(),
                family,
                font: None,
                weight,
                italic: false,
                size,
                color: color.into(),
                align,
                width: None,
                line_height: 1.2,
            },
        );
        n.transform.position = at.into();
        n.transform.anchor = anchor;
        n
    }

    /// Centred text.
    fn label(&mut self, name: &str, text: &str, size: f32, color: Color, at: Vec2) -> Node {
        let w = self.style.weight;
        self.text(name, text, size, color, w, TextAlign::Center, at, Vec2::splat(0.5))
    }

    /// The name of a time source for `zone` (local when none).
    fn time_source(&mut self, zone: Option<&str>) -> String {
        let decl = SourceDecl {
            provider: Provider::Time,
            zone: zone.map(str::to_owned),
            locale: self.style.locale.clone(),
            ..SourceDecl::default_for(Provider::Time)
        };
        let preferred = match zone {
            Some(z) => slug(z.rsplit('/').next().unwrap_or(z)),
            None => "local".to_owned(),
        };
        self.declare(decl, &preferred)
    }

    /// The name under which the scene has a source like `decl`, declaring one
    /// when it has none.
    fn declare(&mut self, mut decl: SourceDecl, preferred: &str) -> String {
        let key = decl.key();
        // The built-in source of the provider, when the scene has not replaced it.
        let builtin = decl.provider.name();
        let overridden = self.sources.iter().any(|s| s.name == builtin);
        if !overridden && SourceDecl::default_for(decl.provider).key() == key {
            return builtin.to_owned();
        }
        if let Some(existing) = self.sources.iter().find(|s| s.key() == key) {
            return existing.name.clone();
        }
        let mut name = preferred.to_owned();
        if Provider::from_name(&name).is_some_and(|p| p != decl.provider) {
            name.push_str("_clock");
        }
        let mut n = 2;
        while self.sources.iter().any(|s| s.name == name) {
            name = format!("{preferred}_{n}");
            n += 1;
        }
        decl.name = name.clone();
        self.sources.push(decl);
        name
    }
}

/// Letters, digits and underscores, starting with a letter, lowercase.
fn slug(s: &str) -> String {
    let mut out: String = s.chars().map(|c| if c.is_ascii_alphanumeric() { c.to_ascii_lowercase() } else { '_' }).collect();
    if !out.chars().next().is_some_and(|c| c.is_ascii_lowercase()) {
        out.insert(0, 'c');
    }
    out
}

fn bind(target: Target, source: &str, from: [f64; 2], to: [f64; 2]) -> Binding {
    Binding { target, mask: None, source: source.to_owned(), map: Some(Mapping { from, to, clamp: true }) }
}

fn mask(source: MaskSource, mode: MaskMode, at: Vec2) -> Mask {
    Mask {
        source,
        mode,
        opacity: Animatable::Constant(1.0),
        invert: false,
        transform: Transform { position: at.into(), ..Default::default() },
    }
}

fn ellipse(diameter: f32, mode: MaskMode, centre: Vec2) -> Mask {
    mask(MaskSource::Shape { kind: MaskShape::Ellipse, size: Vec2::splat(diameter), radius: 0.0.into(), feather: 0.0.into() }, mode, centre)
}

/// A rounded rectangle covering a node box of `size` (or, on a group, the
/// box centred on the group's origin when `centre` is zero).
fn rounded(size: Vec2, radius: f32, centre: Vec2) -> Mask {
    mask(MaskSource::Shape { kind: MaskShape::Rectangle, size, radius: radius.into(), feather: 0.0.into() }, MaskMode::Add, centre)
}

/// A sweep from 12 o'clock clockwise around `centre`.
fn sweep(centre: Vec2) -> Mask {
    mask(
        MaskSource::Gradient {
            kind: GradientKind::Sweep,
            from: Animatable::Constant(centre),
            to: Animatable::Constant(Vec2::new(0.0, 360.0)),
        },
        MaskMode::Intersect,
        Vec2::ZERO,
    )
}

/// A disc.
fn disc(b: &mut Builder, name: &str, diameter: f32, color: Color, at: Vec2) -> Node {
    let mut n = b.solid(name, Vec2::splat(diameter), color, at);
    n.masks.push(ellipse(diameter, MaskMode::Add, Vec2::splat(diameter / 2.0)));
    n
}

/// A ring: a disc with a smaller disc cut out.
fn ring(b: &mut Builder, name: &str, diameter: f32, thickness: f32, color: Color, at: Vec2) -> Node {
    let mut n = disc(b, name, diameter, color, at);
    n.masks.push(ellipse(diameter - 2.0 * thickness, MaskMode::Subtract, Vec2::splat(diameter / 2.0)));
    n
}

/// A hand or tick: a bar pivoting around the origin of its parent, reaching
/// `length` up from it and `tail` down, with rounded ends.
fn bar(b: &mut Builder, name: &str, width: f32, length: f32, tail: f32, color: Color) -> Node {
    let h = length + tail;
    let mut n = b.solid(name, Vec2::new(width, h), color, Vec2::ZERO);
    n.transform.anchor = Vec2::new(0.5, length / h);
    n.masks.push(rounded(Vec2::new(width, h), width / 2.0, Vec2::new(width / 2.0, h / 2.0)));
    n
}

/// The strftime of the hours and minutes.
fn hm(style: &Style) -> &'static str {
    if style.hour12 { "%-I:%M" } else { "%H:%M" }
}

// ---------------------------------------------------------------------------
// Designs

fn digital(b: &mut Builder, size: f32, seconds: bool, date: bool) -> Node {
    let src = b.time_source(b.style.zone.clone().as_deref());
    let st = b.style.clone();
    // Width of the digits in em: four digits and a colon, six with seconds.
    let em = if seconds { 3.9 } else { 2.5 };
    let font = size / em;
    let mut children = Vec::new();
    let pattern = if seconds { format!("{}:%S", hm(&st)) } else { hm(&st).to_owned() };
    let dy = if date { -font * 0.18 } else { 0.0 };
    let time = b.label("Time", &format!("{{{src}:{pattern}}}"), font, st.color, Vec2::new(0.0, dy));
    children.push(b.add(time));
    if st.hour12 {
        let ampm = b.text(
            "AM/PM",
            &format!("{{{src}.ampm}}"),
            font * 0.26,
            st.accent,
            700,
            TextAlign::Left,
            Vec2::new(size / 2.0 + font * 0.12, dy + font * 0.3),
            Vec2::new(0.0, 0.5),
        );
        children.push(b.add(ampm));
    }
    if date {
        let line = b.label(
            "Date",
            &format!("{{{src}.weekday_name}}, {{{src}:%-d}} {{{src}.month_name}}"),
            font * 0.26,
            st.accent,
            Vec2::new(0.0, dy + font * 0.72),
        );
        children.push(b.add(line));
    }
    b.group("Digital clock", children)
}

fn analog(b: &mut Builder, size: f32, smooth: bool, numerals: bool) -> Node {
    let src = b.time_source(b.style.zone.clone().as_deref());
    let st = b.style.clone();
    let r = size / 2.0;
    let mut dial = Vec::new();

    let face = disc(b, "Face", size, alpha(st.color, 0.03), Vec2::ZERO);
    dial.push(b.add(face));
    let rim = ring(b, "Rim", size, (size * 0.008).max(1.0), alpha(st.color, 0.4), Vec2::ZERO);
    dial.push(b.add(rim));

    let mut marks = Vec::new();
    for i in 0..60 {
        let hour = i % 5 == 0;
        let (w, h, a) = if hour { (size * 0.012, size * 0.05, 1.0) } else { (size * 0.005, size * 0.02, 0.45) };
        if hour && numerals {
            continue;
        }
        let inset = size * 0.035;
        let mut tick = b.solid(&format!("Tick {i}"), Vec2::new(w, h), alpha(st.color, a), Vec2::ZERO);
        tick.transform.anchor = Vec2::new(0.5, (r - inset) / h);
        tick.transform.rotation = (i as f32 * 6.0).into();
        marks.push(b.add(tick));
    }
    let ticks = b.group("Ticks", marks);
    dial.push(b.add(ticks));

    if numerals {
        let mut digits = Vec::new();
        for h in 1..=12 {
            let a = (h as f32 * 30.0).to_radians();
            let at = Vec2::new(a.sin(), -a.cos()) * r * 0.76;
            let t = b.label(&format!("Numeral {h}"), &h.to_string(), size * 0.09, st.color, at);
            digits.push(b.add(t));
        }
        let g = b.group("Numerals", digits);
        dial.push(b.add(g));
    }

    let mut hour = bar(b, "Hour hand", size * 0.03, r * 0.5, r * 0.08, st.color);
    hour.bindings.push(bind(Target::Rotation, &format!("{src}.hour_f"), [0.0, 12.0], [0.0, 360.0]));
    dial.push(b.add(hour));
    let mut minute = bar(b, "Minute hand", size * 0.02, r * 0.78, r * 0.1, st.color);
    minute.bindings.push(bind(Target::Rotation, &format!("{src}.minute_f"), [0.0, 60.0], [0.0, 360.0]));
    dial.push(b.add(minute));
    let mut second = bar(b, "Second hand", size * 0.008, r * 0.88, r * 0.18, st.accent);
    let field = if smooth { "second_f" } else { "second" };
    second.bindings.push(bind(Target::Rotation, &format!("{src}.{field}"), [0.0, 60.0], [0.0, 360.0]));
    dial.push(b.add(second));
    let cap = disc(b, "Centre cap", size * 0.045, st.accent, Vec2::ZERO);
    dial.push(b.add(cap));
    b.group("Analog clock", dial)
}

fn stacked(b: &mut Builder, size: f32) -> Node {
    let src = b.time_source(b.style.zone.clone().as_deref());
    let st = b.style.clone();
    let hours = if st.hour12 { "%-I" } else { "%H" };
    // Two lines of digits make a column about as wide as it is tall.
    let font = size * 0.42;
    let w = st.weight.max(700);
    let mut children = Vec::new();
    let h = b.label("Hours", &format!("{{{src}:{hours}}}"), font, st.color, Vec2::new(0.0, -font * 0.46));
    let h = Node { content: bolder(h.content, w), ..h };
    children.push(b.add(h));
    let m = b.label("Minutes", &format!("{{{src}:%M}}"), font, st.accent, Vec2::new(0.0, font * 0.46));
    let m = Node { content: bolder(m.content, w), ..m };
    children.push(b.add(m));
    let date = b.label(
        "Date",
        &format!("{{{src}.weekday_name:upper}}  {{{src}:%-d}} {{{src}.month_short:upper}}"),
        font * 0.13,
        alpha(st.color, 0.7),
        Vec2::new(0.0, font * 1.12),
    );
    children.push(b.add(date));
    b.group("Stacked clock", children)
}

fn bolder(content: Content, weight: u16) -> Content {
    match content {
        Content::Text { text, family, font, italic, size, color, align, width, line_height, .. } => {
            Content::Text { text, family, font, weight, italic, size, color, align, width, line_height }
        }
        other => other,
    }
}

fn rings(b: &mut Builder, size: f32, smooth: bool) -> Node {
    let src = b.time_source(b.style.zone.clone().as_deref());
    let st = b.style.clone();
    let thickness = size * 0.035;
    let step = size * 0.085;
    let seconds_field = if smooth { "second_f" } else { "second" };
    // Outermost first: seconds, minutes, hours.
    let rings = [
        ("Seconds", format!("{src}.{seconds_field}"), 60.0, alpha(st.accent, 1.0)),
        ("Minutes", format!("{src}.minute_f"), 60.0, alpha(st.accent, 0.8)),
        ("Hours", format!("{src}.hour_f"), 12.0, alpha(st.accent, 0.6)),
    ];
    let mut children = Vec::new();
    for (i, (name, source, full, color)) in rings.into_iter().enumerate() {
        let d = size - 2.0 * step * i as f32;
        let track = ring(b, &format!("{name} track"), d, thickness, alpha(st.color, 0.06), Vec2::ZERO);
        children.push(b.add(track));
        let mut fill = ring(b, name, d, thickness, color, Vec2::ZERO);
        fill.masks.push(sweep(Vec2::splat(d / 2.0)));
        fill.bindings.push(Binding {
            target: Target::Sweep,
            mask: Some(2),
            source,
            map: Some(Mapping { from: [0.0, full], to: [0.0, 360.0], clamp: true }),
        });
        children.push(b.add(fill));
    }
    let inner = size - 6.0 * step;
    let font = inner / 2.9;
    let time = b.label("Time", &format!("{{{src}:{}}}", hm(&st)), font, st.color, Vec2::new(0.0, -font * 0.12));
    children.push(b.add(time));
    let date = b.label("Date", &format!("{{{src}.weekday_short:upper}} {{{src}:%-d}} {{{src}.month_short:upper}}"), font * 0.25, st.accent, Vec2::new(0.0, font * 0.5));
    children.push(b.add(date));
    b.group("Ring clock", children)
}

fn world(b: &mut Builder, size: f32, cities: &[City]) -> Node {
    let st = b.style.clone();
    let row = size * 0.17;
    let total = row * cities.len() as f32;
    let mut children = Vec::new();
    for (i, city) in cities.iter().enumerate() {
        let src = b.time_source(Some(&city.zone));
        let y = -total / 2.0 + row * (i as f32 + 0.5);
        let label = b.text(
            &format!("{} name", city.label),
            &escape(&city.label),
            row * 0.36,
            st.color,
            st.weight,
            TextAlign::Left,
            Vec2::new(-size / 2.0, y - row * 0.13),
            Vec2::new(0.0, 0.5),
        );
        children.push(b.add(label));
        let day = b.text(
            &format!("{} day", city.label),
            &format!("{{{src}.weekday_name:upper}}"),
            row * 0.2,
            alpha(st.color, 0.55),
            st.weight,
            TextAlign::Left,
            Vec2::new(-size / 2.0, y + row * 0.25),
            Vec2::new(0.0, 0.5),
        );
        children.push(b.add(day));
        let time = b.text(
            &format!("{} time", city.label),
            &format!("{{{src}:{}}}", hm(&st)),
            row * 0.62,
            st.accent,
            st.weight,
            TextAlign::Right,
            Vec2::new(size / 2.0, y),
            Vec2::new(1.0, 0.5),
        );
        children.push(b.add(time));
        if i + 1 < cities.len() {
            let line = b.solid(&format!("Divider {}", i + 1), Vec2::new(size, 1.0), alpha(st.color, 0.15), Vec2::new(0.0, y + row / 2.0));
            children.push(b.add(line));
        }
    }
    b.group("World clock", children)
}

/// Text that shows `text` as it is.
fn escape(text: &str) -> String {
    text.replace('{', "{{").replace('}', "}}")
}

fn date_tile(b: &mut Builder, size: f32) -> Node {
    let src = b.time_source(b.style.zone.clone().as_deref());
    let st = b.style.clone();
    let (w, h) = (size, size * 1.1);
    let band = h * 0.28;
    let mut tile = Vec::new();
    let panel = b.solid("Panel", Vec2::new(w, h), hex("#1b1e26"), Vec2::ZERO);
    tile.push(b.add(panel));
    let header = b.solid("Header", Vec2::new(w, band), st.accent, Vec2::new(0.0, -h / 2.0 + band / 2.0));
    tile.push(b.add(header));
    let month = b.label("Month", &format!("{{{src}.month_name:upper}}"), band * 0.46, hex("#0b0d12"), Vec2::new(0.0, -h / 2.0 + band / 2.0));
    let month = Node { content: bolder(month.content, 700), ..month };
    tile.push(b.add(month));
    let day = b.label("Day", &format!("{{{src}.day}}"), h * 0.42, st.color, Vec2::new(0.0, h * 0.04));
    let day = Node { content: bolder(day.content, 700), ..day };
    tile.push(b.add(day));
    let weekday = b.label("Weekday", &format!("{{{src}.weekday_name}}"), h * 0.1, alpha(st.color, 0.7), Vec2::new(0.0, h * 0.37));
    tile.push(b.add(weekday));
    let mut clip = b.group("Tile", tile);
    clip.masks.push(rounded(Vec2::new(w, h), size * 0.12, Vec2::ZERO));
    let clip = b.add(clip);
    b.group("Date tile", vec![clip])
}

fn weather(b: &mut Builder, size: f32, city: &str, units: Units) -> Node {
    let st = b.style.clone();
    let decl = SourceDecl {
        provider: Provider::Weather,
        city: Some(city.to_owned()),
        units: Some(units),
        ..SourceDecl::default_for(Provider::Weather)
    };
    let src = b.declare(decl, "weather");
    let mut children = Vec::new();
    let icon = b.text(
        "Icon",
        &format!("{{{src}.icon}}"),
        size * 0.3,
        st.color,
        400,
        TextAlign::Left,
        Vec2::new(-size / 2.0, -size * 0.05),
        Vec2::new(0.0, 0.5),
    );
    children.push(b.add(icon));
    let temp = b.text(
        "Temperature",
        &format!("{{{src}.temperature:.0}}{{{src}.unit}}"),
        size * 0.22,
        st.color,
        st.weight,
        TextAlign::Right,
        Vec2::new(size / 2.0, -size * 0.1),
        Vec2::new(1.0, 0.5),
    );
    children.push(b.add(temp));
    let condition = b.text(
        "Condition",
        &format!("{{{src}.condition}}"),
        size * 0.07,
        st.accent,
        st.weight,
        TextAlign::Right,
        Vec2::new(size / 2.0, size * 0.05),
        Vec2::new(1.0, 0.5),
    );
    children.push(b.add(condition));
    let range = b.text(
        "High and low",
        &format!("↑ {{{src}.high:.0}}°   ↓ {{{src}.low:.0}}°"),
        size * 0.055,
        alpha(st.color, 0.7),
        st.weight,
        TextAlign::Right,
        Vec2::new(size / 2.0, size * 0.14),
        Vec2::new(1.0, 0.5),
    );
    children.push(b.add(range));
    let place = b.text(
        "City",
        &format!("{{{src}.city}}"),
        size * 0.055,
        alpha(st.color, 0.7),
        st.weight,
        TextAlign::Left,
        Vec2::new(-size / 2.0, size * 0.14),
        Vec2::new(0.0, 0.5),
    );
    children.push(b.add(place));
    b.group("Weather", children)
}

fn system(b: &mut Builder, size: f32) -> Node {
    let st = b.style.clone();
    let row = size * 0.2;
    let bar_h = size * 0.022;
    let rows = [
        ("CPU", "{cpu.total:.0}%", "cpu.total"),
        ("RAM", "{ram.used_gb:.1} / {ram.total_gb:.0} GB", "ram.percent"),
        ("NET", "↓ {net.down:rate}   ↑ {net.up:rate}", ""),
    ];
    let mut children = Vec::new();
    let total = row * rows.len() as f32;
    for (i, (name, value, source)) in rows.into_iter().enumerate() {
        let y = -total / 2.0 + row * (i as f32 + 0.5);
        let label = b.text(
            &format!("{name} label"),
            name,
            row * 0.26,
            st.accent,
            700,
            TextAlign::Left,
            Vec2::new(-size / 2.0, y - row * 0.2),
            Vec2::new(0.0, 0.5),
        );
        children.push(b.add(label));
        let val = b.text(
            &format!("{name} value"),
            value,
            row * 0.26,
            st.color,
            st.weight,
            TextAlign::Right,
            Vec2::new(size / 2.0, y - row * 0.2),
            Vec2::new(1.0, 0.5),
        );
        children.push(b.add(val));
        if !source.is_empty() {
            let mut track = b.solid(&format!("{name} track"), Vec2::new(size, bar_h), alpha(st.color, 0.07), Vec2::new(-size / 2.0, y + row * 0.18));
            track.transform.anchor = Vec2::new(0.0, 0.5);
            track.masks.push(rounded(Vec2::new(size, bar_h), bar_h / 2.0, Vec2::new(size / 2.0, bar_h / 2.0)));
            children.push(b.add(track));
            let mut fill = b.solid(&format!("{name} bar"), Vec2::new(size, bar_h), st.accent, Vec2::new(-size / 2.0, y + row * 0.18));
            fill.transform.anchor = Vec2::new(0.0, 0.5);
            fill.masks.push(rounded(Vec2::new(size, bar_h), bar_h / 2.0, Vec2::new(size / 2.0, bar_h / 2.0)));
            // Not exactly zero: an empty bar is a degenerate matrix.
            fill.bindings.push(bind(Target::ScaleX, source, [0.0, 100.0], [0.001, 1.0]));
            children.push(b.add(fill));
        }
    }
    b.group("System monitor", children)
}

#[cfg(test)]
mod tests {
    use super::*;
    use walrus_scene::CompiledScene;

    fn scene_with(spec: &Spec) -> SceneDocument {
        let mut doc = SceneDocument::new(1280, 720);
        let cmd = insert(spec, &doc, Vec2::new(640.0, 360.0));
        cmd.apply(&mut doc).expect("the widget is a valid scene");
        doc
    }

    #[test]
    fn every_design_builds_a_valid_scene_that_compiles() {
        for design in Design::catalogue() {
            let spec = Spec::new(design);
            let doc = scene_with(&spec);
            assert_eq!(doc.root.len(), 1, "{}", spec.design.name());
            let compiled = CompiledScene::compile(&doc, std::path::Path::new(".")).unwrap();
            assert!(compiled.is_animated(), "{} reads live data", spec.design.name());
            // And survives the round trip through the file format.
            // (Colours are stored as 8-bit hex, so compare the text.)
            assert_eq!(SceneDocument::from_json(&doc.to_json()).unwrap().to_json(), doc.to_json());
        }
    }

    #[test]
    fn a_widget_goes_in_and_comes_out_as_one_undo_step() {
        use walrus_scene::command::History;
        let mut doc = SceneDocument::new(800, 600);
        let before = doc.clone();
        let mut h = History::default();
        let spec = Spec::new(Design::World { cities: vec![City::new("Tokyo", "Asia/Tokyo"), City::new("Paris", "Europe/Paris")] });
        let cmd = insert(&spec, &doc, Vec2::new(400.0, 300.0));
        h.apply(&mut doc, cmd).unwrap();
        assert_eq!(doc.sources.iter().map(|s| s.name.as_str()).collect::<Vec<_>>(), vec!["tokyo", "paris"]);
        assert!(h.undo(&mut doc).unwrap());
        assert_eq!(doc, before);
    }

    #[test]
    fn sources_are_reused_not_repeated() {
        let mut doc = SceneDocument::new(800, 600);
        let tokyo = Spec { style: Style { zone: Some("Asia/Tokyo".into()), ..Style::default() }, ..Spec::new(Design::Digital { seconds: false, date: false }) };
        for _ in 0..2 {
            insert(&tokyo, &doc, Vec2::ZERO).apply(&mut doc).unwrap();
        }
        assert_eq!(doc.sources.len(), 1, "two Tokyo clocks share one source");
        assert_eq!(doc.root.len(), 2);
        // Local time is the built-in source: nothing to declare.
        let local = Spec::new(Design::Stacked);
        insert(&local, &doc, Vec2::ZERO).apply(&mut doc).unwrap();
        assert_eq!(doc.sources.len(), 1);
        // A scene that replaced `time` gets a source of its own for local time.
        let mut custom = SceneDocument::new(100, 100);
        custom.sources.push(SourceDecl { name: "time".into(), provider: Provider::Time, zone: Some("UTC".into()), ..Default::default() });
        insert(&local, &custom, Vec2::ZERO).apply(&mut custom).unwrap();
        assert_eq!(custom.sources.iter().map(|s| s.name.as_str()).collect::<Vec<_>>(), vec!["time", "local"]);
    }

    #[test]
    fn widgets_do_not_clash_with_existing_ids() {
        let mut doc = SceneDocument::new(800, 600);
        for design in Design::catalogue() {
            insert(&Spec::new(design), &doc, Vec2::ZERO).apply(&mut doc).unwrap();
        }
        assert_eq!(doc.root.len(), Design::catalogue().len());
    }

    #[test]
    fn city_names_with_braces_are_shown_as_they_are() {
        let spec = Spec::new(Design::World { cities: vec![City::new("Odd {name}", "UTC")] });
        let doc = scene_with(&spec);
        let node = doc.nodes.iter().find(|n| n.name == "Odd {name} name").unwrap();
        match &node.content {
            Content::Text { text, .. } => assert_eq!(text, "Odd {{name}}"),
            _ => panic!(),
        }
    }

    /// What the host would tell the loop about the scene at scene time 0.
    fn next_change(spec: &Spec) -> walrus_core::NextChange {
        use crate::{Providers, SceneInputs};
        use walrus_scene::eval::{Resources, Texture, View, evaluate};
        struct Host<'a>(&'a Providers, &'a SceneInputs);
        impl Resources for Host<'_> {
            fn image(&self, _: u32) -> Option<Texture> {
                None
            }
            fn animated_frame(&self, _: u32, _: f64) -> Option<(Texture, walrus_core::NextChange)> {
                None
            }
            fn video_frame(&self, _: u32, _: f64) -> Option<(Texture, walrus_core::NextChange)> {
                None
            }
            fn input(&self, input: u32, time: f64) -> Option<(walrus_scene::bind::Value, walrus_core::NextChange)> {
                self.1.read(self.0, input, time)
            }
        }
        let doc = scene_with(spec);
        let scene = CompiledScene::compile(&doc, std::path::Path::new(".")).unwrap();
        let mut providers = Providers::new(std::sync::Arc::new(|| {}), None);
        let inputs = SceneInputs::bind(&mut providers, &scene);
        let view = View { canvas_to_output: walrus_core::Affine2::IDENTITY, size: walrus_core::SizeU::new(1280, 720), cache: None };
        evaluate(&scene, 0.0, &view, &Host(&providers, &inputs)).next_change
    }

    #[test]
    fn designs_wake_the_host_only_as_often_as_they_change() {
        use walrus_core::NextChange::{At, Continuous};
        let seconds = |c| matches!(c, At(t) if t > 0.0 && t <= 1.01);
        let minutes = |c| matches!(c, At(t) if t > 0.0 && t <= 60.01);
        assert!(seconds(next_change(&Spec::new(Design::Analog { smooth: false, numerals: false }))), "ticking dial: once a second");
        assert_eq!(next_change(&Spec::new(Design::Analog { smooth: true, numerals: false })), Continuous, "smooth dial: every frame");
        let c = next_change(&Spec::new(Design::Rings { smooth: false }));
        assert!(seconds(c), "{c:?}");
        assert!(minutes(next_change(&Spec::new(Design::Digital { seconds: false, date: true }))), "digits: once a minute");
        assert!(seconds(next_change(&Spec::new(Design::Digital { seconds: true, date: false }))));
        assert!(minutes(next_change(&Spec::new(Design::Stacked))));
        assert!(minutes(next_change(&Spec::new(Design::World { cities: vec![City::new("A", "UTC"), City::new("B", "Asia/Tokyo")] }))));
        // The date changes at midnight: at most a day away.
        assert!(matches!(next_change(&Spec::new(Design::DateTile)), At(t) if t <= 86_400.01));
    }
}
