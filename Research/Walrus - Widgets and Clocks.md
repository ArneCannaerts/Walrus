---
tags: [walrus, architecture, widgets, clocks]
created: 2026-12-08
---
# Widgets and clocks
Back to [[Walrus - Research Index]] · related: [[Walrus - Scene, Layers and Masking]]

## Widget = data provider + presentation template
The renderer does not know what a widget is. A widget is split into two independent halves:

1. **Data providers** (in the widget runtime): `time`, `date`, `cpu`, `gpu`, `ram`, `network`, `uptime`, `weather`, `media` (now playing), `calendar`, `text`, plus plugin providers. Each exposes typed values (`cpu.total: f32`, `media.title: String`, ...).
2. **Presentation template**: an ordinary scene subtree (text, shapes, images, masks, effects) whose properties are bound to provider values with format strings and mappings, e.g. text = `"{cpu.total:.0}%"`, ring arc length = `cpu.total / 100`.

```rust
// Shape of the extension point (illustrative, not final code)
trait DataProvider {
    fn id(&self) -> &str;
    fn schema(&self) -> ValueSchema;              // what values it publishes
    fn min_interval(&self) -> Duration;           // e.g. weather: 10 min
    fn poll(&mut self, now: Instant) -> Values;   // called by the runtime
}
```

### Why this split
- **Shared polling:** five CPU widgets on three monitors still mean one CPU read per interval.
- **Visibility-aware:** a provider runs only while at least one visible widget subscribes to it, at the shortest interval any of those widgets asked for.
- **New widgets without code:** most "custom widgets" are just new templates. New data sources are new providers (built-in or WASM plugin). Neither requires changing the engine.

### Widget features
Position, anchor and scale come from the node transform. Z-order comes from the tree. Styling, transparency, animations and masks are ordinary node properties. Each widget instance stores its own config (provider options such as weather location, update interval, enabled flag). Placement is independent of the wallpaper mode; see [[Walrus - Multi-Monitor Design]].

## Clock system
A clock is a widget whose provider is `time` (with time zone, 12/24h, locale) and whose template is a **clock design**.

- **Design = template package**: a small scene subtree + parameter schema (fonts, colours, gradients, size, transparency, shadows, date format, alignment, spacing, background, border, transitions). Adding a design = adding a file to `assets/clocks/` or importing a package. No engine change.
- **Code-driven designs**, when a template is not expressive enough (for example a futuristic segmented ring with per-segment animation), are WGSL shader packages or later WASM plugins.
- **Initial designs:** Minimal digital, Analog (SDF face, hands with smooth or ticking motion), Typographic (large stacked hours/minutes), Sci-fi ring (arcs and glow), World clock (list of zones), Date block.
- **Transitions:** digit roll, fade, slide, flip, implemented as animatable properties driven by `time` with the change moment known in advance.
- **Correctness:** time-zone math via jiff (DST transitions, unusual offsets); tests for DST edges, 12/24h, locale date formats.
- **Efficiency:** the time provider publishes "next change" (next second, or next minute if seconds are not shown), so a minute clock wakes the host once a minute.

## Status after M5 (2026-12-09)
Built and documented in `docs/adr/0008-m5-widgets-and-clocks.md`; this note keeps the plan, the ADR the decisions.

- **Done:** providers `time`, `cpu`, `ram`, `net`, `uptime`, `weather` (Open-Meteo, cached, back-off); shared per source, sampled only while a visible output's scene reads them; one wake-up per sample; clock providers publish their next change (DST-correct, locale names from Windows). Scene format has `sources`, text templates and property bindings; a new `sweep` mask gives arcs and rings.
- **Deviation from the plan above:** clock designs are *generated* by Rust functions (`walrus_widgets::designs`) into ordinary nodes instead of template files with a parameter schema, because options change a design's structure (number of cities, numerals) and the studio regenerates a widget when options change. The result is still a plain subtree; template packages can come later by saving one.
- **Designs:** digital, analog (ticking or smooth), stacked, rings, world clock, date tile, plus a weather card and a system monitor.
- **Not yet:** `gpu`, `media`, `calendar` providers; digit transitions and colour bindings; plugin providers (M9).
- **Costs measured:** ticking analog clock 0.3 ms CPU once a second; digital minute clock 0.04 ms once a minute; smooth second hand about 2% of one core.
