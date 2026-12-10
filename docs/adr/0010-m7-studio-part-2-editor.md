# ADR 0010: M7 studio, part 2 (the scene editor)

Status: accepted, 2026-12-10

## Context

M7 turns the studio from a place that sets wallpapers into one that makes
them: canvas with gizmos, a layer tree with drag and drop, a property panel,
masks, a widget browser, undo and redo, `.walrus` packages and templates.
The scene format, the `Command` type with its `History` (ADR 0003) and the
widget designs (ADR 0008) already exist; this milestone is the tool on top.
Nothing changes in the host, so host memory is as it was after M6.

## Decisions

### The editor's logic is a crate without a window

`walrus-editor` holds everything that is not drawing: the `Editor` (document,
history, selection, every edit the studio offers), `geometry` (where layers
are on the canvas, picking, the maths behind move, rotate and scale),
`schema` (what can be edited on a layer or mask), `masks`, `package` and
`templates`. The studio's `editor_page`, `editor_props` and `editor_preview`
only turn pointer and keyboard input into calls to it and draw the result.
That is what makes the editor testable without a screen: 29 tests in the crate
plus seven in the studio that play scripted pointer input into the real canvas
code.

### Every edit is a `Command`, so every edit undoes

The editor never changes the document directly except while a *gesture* runs.
`Editor::run` applies one `Command` (validating the whole document, as
before) and records it as one undo step; a command that leaves the scene as it
was records nothing (`History::apply_if_changed`, new), so undo never has a
step that does nothing. A drag, a slider move or typing is a gesture:
`begin_gesture`, many `gesture_edit` calls that change the nodes in place and
are not recorded, then `end_gesture`, which puts the nodes back and applies
the net change as one command. Anything that starts another command cancels a
running gesture, and Escape cancels a drag. Several layers can move in one
gesture and come back as one step.

The property tests (`any_sequence_of_edits_undoes_to_the_start_and_redoes_to_the_end`)
run 12 seeded random sequences of 60 edits (add, delete, duplicate, group,
ungroup, reorder, drop into groups, gestures, property edits), including
edits that are refused. They check that a refused edit leaves the document
untouched, that every state validates, that undoing every step returns the
starting document exactly and that redoing returns the final one.

### The property panel is data

`schema::node_fields` and `schema::mask_fields` list, per kind of layer or
mask, each field's name, control (`Float`, `Vec2`, `Color`, `Bool`, `Text`,
`Choice`), range, whether it can have keyframes, and a hint. `get` and `set`
read and write by name. The panel loops over the list; a new property is one
entry and no panel code. Tests check that for every kind of layer and mask,
every field reads what was written, writing the current value changes
nothing, and the result still validates.

### Keyframes are edited where the value is, at the time shown

A property is either a constant or a track. The diamond beside a property
starts animating it (one keyframe at the current time), adds or removes the
keyframe at the current time, and a right click stops animating (keeping the
value at that time). Editing an animated property at time *t*, in the panel or
by dragging on the canvas, changes the keyframe at *t* or adds one (times are
kept to the millisecond so that scrubbing finds the same keyframe again).
The timeline shows the selected layer's keyframes and scrubs, plays (looping
at the last keyframe) and snaps to the millisecond. No curve editor yet.

### Canvas gizmos use the evaluator's own placement

`geometry::placement` is `translate(position) * rotate * skew * scale *
translate(-anchor * size)`, the same as the evaluator. A click picks the
topmost layer under the pointer that is visible, enabled and not locked
(inside a group the whole top-level group is picked, Alt reaches the layer
inside). The selected layer gets four scale handles, a rotate handle and its
pivot; dragging inside moves it. Moves are computed in the parent's space, so
layers inside scaled or rotated groups follow the pointer exactly. Shift
constrains a move to one axis, snaps rotation to 15 degrees and keeps the
proportions when scaling. Arrow keys nudge by one pixel (ten with Shift).
Handles are tested where the button went *down*, not where egui recognises
the drag a few pixels later.

Text boxes are measured with the real fonts, on the preview thread, from the
text as written. A text that is filled in from live data (`{time:%H:%M}`) is
therefore measured at its template's length, which can make its box wider than
what is drawn. Nothing is lost by it and fixing it needs the evaluator's text
filling to be callable without a frame; left for later.

### Masks

A layer's masks are listed in its panel, in the order they combine. Each can
be added (rectangle, ellipse, linear or radial fade, sweep, a picture of the
scene, another layer), reordered, removed, and edited through the same schema.
Removing or moving a mask carries its bindings with it (`masks::remove`,
`masks::shift`). The open mask is outlined on the canvas with handles: a shape
mask moves by its centre and resizes by a corner, a gradient moves its two
points.

### The preview is drawn with the software rasterizer, on a thread

ADR 0009 left open whether the live preview should use the real GPU. It
stays on WARP: the editor is idle between edits, the picture is at most 1280
pixels wide, requests are merged so only the newest is drawn, and pictures
stay on the GPU between drawings (`Previewer::with_cache`, keyed by path and
modified time). That keeps the studio off the driver the wallpapers present
through. The cost is a visible lag behind the pointer on complex scenes while
dragging; the gizmos are drawn by egui from the document and do not lag. If
the manual check (docs/manual-tests-m7.md) finds the lag too large, drawing on
the real adapter is a one-line change in `Previewer::with_cache`.

### `.walrus` packages

A package is a zip with `manifest.json`, `scene.json` and the assets the scene
uses (not the ones it does not) under `assets/`. Pictures and videos are
stored, the rest deflated, using the `zip` crate with only `deflate-flate2-zlib-rs`
(no zopfli, no encryption). Importing treats the file as untrusted: only those
three kinds of names are accepted; names that leave the folder, links, extra
files, more than 4096 entries, more than 4 GB unpacked, entries that are larger
than their header says, scenes that do not validate and scenes that name
missing assets are all refused. The import is made in a hidden folder and moved
to a free name only when everything checked out, so a refusal leaves nothing
behind. Export and import run on a thread of their own.

### Templates and widgets

New scenes start from a template (blank, digital, analog and ring clocks,
system monitor); they are made from the widget designs, so they bring their
data sources with them. The editor's *Add > Clock or widget* adds any design
to the open scene as one undo step, together with the sources it needs.
Pictures and videos are copied into the scene's `assets` folder (on a thread)
under a name that is free, and registered once.

### What the editor does not do yet

Curves for easing, editing several layers' properties at once, snapping to
guides, editing font assets, scene-level data sources and bindings by hand
(widgets bring theirs), and a tilted view of masks of picture or layer kind.
Each is an addition to the schema or the page, not a change of design.
