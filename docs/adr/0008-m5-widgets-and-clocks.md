# ADR 0008: M5 widgets and clocks

Status: accepted, 2026-12-09

## Context

[ADR 0006](0006-m5-text.md) drew text. This ADR covers what fills it in:
data providers (time, CPU, memory, network, uptime, weather), the way a scene
reads them, and the clock and widget designs built on both. The approved
architecture says the renderer does not know what a widget is, providers are
shared and run only while someone looks, and a clock knows when it changes
next so that a minute clock wakes the host once a minute. All of that holds;
the choices below are how.

## Decisions

### Scene format: sources, templates, bindings

Scenes read data in three ways, all declared in `scene.json`
(`walrus-scene::bind`):

- `sources`: named instances of a provider with options (`tokyo`: provider
  `time`, zone `Asia/Tokyo`; `home`: provider `weather`, city `Brussels`).
  Each provider also has a built-in default source with its own name (`time`,
  `cpu`, `ram`, `net`, `uptime`); weather has none because it needs a place.
- Text templates: `{cpu.total:.0}%`, `{tokyo:%H:%M}`,
  `{weather.condition:upper}`. Format specs are `[0][width][.precision]` for
  numbers plus `bytes`, `rate`, `dur`, `clock`, `upper`, `lower` and `title`.
  Time sources also take `strftime` patterns.
- Property bindings: a node's `opacity`, `rotation`, `scale`, `scale_x`,
  `scale_y`, `x`, `y`, or one of its masks' `sweep` and `opacity`, can be
  driven by a numeric field, optionally through a linear `map`. A bound
  property replaces the property's own value and animation while the value
  exists.

Everything is checked when the scene is loaded: unknown sources and fields,
a text field where a number is needed, duplicate drivers of one property, a
sweep binding on a mask that is not a sweep, bad `strftime` patterns. The
errors name the node, so a hand-edited file is not silently half working.
Values are read when the scene is evaluated through one new method on
`Resources` (`input(index, time) -> (value, next change)`), so the evaluator
stays a pure function of scene, time, view and resources and the golden
tests can freeze the clock.

**Behaviour change:** in text, `{` and `}` now start and end placeholders, so
a literal brace is written `{{` or `}}`. No existing scene or test used
braces; scenes saved before this change keep working unless they have some.

**Compiled cache** (version 5): the compiler resolves each `source.field`
once into a shared input table, turns templates into parts, and keeps a node's
bindings with its compiled form. Nodes with a template or a binding count as
animated, so the host tracks window visibility for them. The compiled
types mirror `SourceDecl` and `Mapping` because postcard cannot skip fields.

### A sweep mask for rings

Ring clocks and progress rings need an arc whose length follows a value.
Gradient masks gain a third kind, `sweep`: `from` is the centre and `to` is
the start angle and extent in degrees, measured clockwise from 12 o'clock.
It is a shader branch in the existing mask pass, no new pipeline, with soft
edges one pixel wide along the arc and no seam at 360. A golden image covers
quarter, half, ring arc, full turn, an arc across 12 o'clock, a sliver, none
and a moved and rotated sector.

### Providers: `walrus-widgets`

A new crate holds the runtime. `Providers` keeps one instance per distinct
source (provider plus options), whatever scene or name asks for it:

- **Time and uptime** are computed when read, with no thread. The time
  provider uses jiff 0.2 (bundled zone data on Windows, so zones do not
  depend on the machine). Every reading says when it next changes: the next
  second, minute, hour or day boundary in the source's zone, DST changes
  included (tested around spring and autumn transitions, and for zones with
  half-hour and 45-minute offsets), plus 2 ms so the redraw never lands just
  before the boundary. `second_f` is continuous, so a smooth second hand
  redraws every frame and nothing else does.
- **CPU, RAM and network** are sampled on a thread of their own per source
  (1 s, 2 s, 1 s). **Weather** polls Open-Meteo (city lookup, then forecast)
  every 10 minutes, never faster than 5, caches the last answer in
  `%LOCALAPPDATA%\Walrus\cache\weather`, shows the cached answer at start,
  and backs off after failures (2, 4, 8 minutes, up to the interval).
- Samplers run only while `set_active` names them. The host names the
  sources read by scenes on outputs that are visible and allowed to animate,
  so a covered, paused, locked or sleeping wallpaper samples nothing. A new
  sample wakes the host's loop, which redraws only the visible outputs whose
  scene reads that source. Outputs that were covered redraw when uncovered.
- Platform pieces added to `walrus-platform`: `sysinfo` (`GetSystemTimes`,
  `GlobalMemoryStatusEx`, `GetIfTable2`, `GetTickCount64`), `http` (blocking
  WinHTTP, https only, size limit, timeout) and `locale` (month and weekday
  names from `GetLocaleInfoEx`, so names follow the user's language).

No new HTTP, TLS or JSON-over-HTTP dependency: WinHTTP is part of Windows 10,
uses the system's proxy and certificate settings, and costs no binary size.
Threads use 256 KB stacks.

### Designs are generated, not template files

The research notes planned clock designs as template packages (a scene file
plus a parameter schema). This implements them as Rust functions that turn a
`Spec` (design, size, colours, family, 12/24 hour, zone, locale, options) into
ordinary nodes, sources and bindings (`walrus_widgets::designs`).
**This deviates from the plan on purpose:** parameters such as the number of
cities or whether numerals show change the *structure* of the subtree, which
a template file cannot express without a scripting language, and the studio
needs to regenerate a widget when its options change. The result is the same
as the plan promises: an ordinary subtree the user can take apart and
restyle, nothing special to the renderer or the host, and a designer can
still make template packages later by saving such a subtree. `insert` returns
one undoable command (`Command::Batch` of `SetSources` and `Insert`, both new)
that adds the nodes and the sources they need, reusing a source the scene
already has.

Designs: digital (with seconds and date), analog (ticking or smooth, with or
without numerals), stacked, rings, world clock (any number of cities), date
tile, weather card and system monitor. Hours, minutes and seconds use the
fields that change at the right rate: `hour_f` once a minute, `minute_f` once
a second, `second` once a second, `second_f` every frame.

## Tests

- `walrus-scene`: format round trip, validation messages, binding and
  template evaluation with a fake live source (missing values show `--`,
  bound properties replace animations, bound groups move what masks read),
  compile and cache round trip, `SetSources` and `Batch` undo as one step.
- `walrus-widgets` (35): time zones, DST edges, strftime, locale names,
  next-change boundaries; weather parsing, WMO table and cache; pollers
  start only when wanted and stop when hidden, one thread per shared source,
  threads joined on drop; every design builds a valid, compilable scene and
  round trips through the file; widgets get fresh ids and share sources; a
  ticking dial wakes once a second, a smooth one every frame, digits once a
  minute, the date tile at most daily.
- Golden images (WARP): `sweep`, and `widgets`, seven designs at a frozen
  moment (Wednesday 9 December 2026, 14:07:23 in Brussels) with sample
  readings for CPU, memory, network and weather.

## Measurements

`scene_cost` (now fed by the same `Preview` readings, with the clock moving
with scene time), RX 5700 XT, 1920x1080, 600 frames:

| Widget | CPU per frame | GPU per frame | Layers |
| --- | --- | --- | --- |
| Digital, date | 0.04 ms | 0.03 ms | none |
| Analog, ticking, numerals | 0.31 ms | 0.36 ms | 4.0 MB |
| Analog, smooth | 0.30 ms | 0.36 ms | 4.0 MB |
| Ring clock | 0.31 ms | 0.41 ms | 6.1 MB |
| System monitor | 0.21 ms | 0.24 ms | 1.4 MB |
| Digital with seconds, smooth analog, rings, system together (91 nodes) | 0.77 ms | 0.66 ms | 10.5 MB |

A ticking analog clock therefore costs 0.3 ms of CPU once a second; a smooth
second hand costs 18 ms of CPU per second (about 2% of one core); a digital
minute clock costs 0.04 ms once a minute. The layer memory is released when
nothing animates. The host's private memory with an analog clock scene loaded
(text engine included) was 168 MB, 117 MB working set; it did not grow with
the providers (they add a few kilobytes and, while sampling, a 256 KB thread
stack each). The measurements of wake-ups per second of the running host
could not be taken: the displays were asleep (Windows reported the display
as off), so the host rightly drew nothing. `tools/measure-host.ps1` does the
same measurement on a desktop in use.

## Found on the way

The text system woke the host from the font thread *before* the thread had
finished, and the host looked at `is_finished()` on waking. If it looked a
moment too early, nothing woke it again and every scene with text waited for
ever for its fonts (until some unrelated event happened). The thread now
marks itself done before waking, also when it panics.

## Not covered, known costs

- Weather needs a city name (geocoded by Open-Meteo) or coordinates; no
  location service.
- Not built: media (now playing) and calendar providers (they need
  Windows Runtime APIs and a user's account; planned with the plugin work),
  GPU load (no free API that works on every vendor), text colour bindings,
  digit transitions (roll, fade, flip). Colours and transitions need more
  bindable properties; the binding mechanism does not change for them.
- The host does not listen for `WM_TIMECHANGE`, so after the user changes the
  system clock a clock shows the new time at its next scheduled wake-up (at
  most a minute for a minute clock). A changed time zone is picked up at the first
  redraw more than 10 seconds later.
- Format specs are not localised (decimal separator is always `.`).
- The system monitor reads total network traffic of all hardware adapters
  that are up; there is no choice of adapter.
