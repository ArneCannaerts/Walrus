# Walrus user guide

## First steps

1. Open **Walrus Studio** from the Start menu. The sidebar says whether the
   host is running; if not, press **Start the host**. Until you choose
   something, the host shows the picture Windows already uses.
2. Go to **Library**. Add pictures or videos (**Add files**, **Add folder**, or
   drop them on the window). Click one to set it on the monitors named in
   *Clicking Set changes*.
3. Go to **Monitors** to give each monitor its own wallpaper, choose how a
   picture fits (Fill, Fit, Stretch, Center, Tile), and make groups that span
   one picture over several monitors or mirror it.
4. In **Settings**, turn on *Start the Walrus host when I sign in* if you want
   the wallpaper to come back after a restart.

The tray icon of the host has Pause/Resume, Reload configuration, Open
configuration folder and Quit.

## When the wallpaper pauses

Moving wallpapers stop drawing when a maximized window or a game covers them,
when Windows' battery saver is on, optionally whenever the PC runs on battery,
and while the display is off. Settings > *When
animated wallpapers pause* turns each rule on or off and caps the frame rate.
A still picture is drawn once and then costs nothing.

## Scenes

A scene is a folder with `scene.json` and the pictures, videos and fonts it
uses. Scenes can hold pictures, videos, text, shapes, groups, masks, and
widgets that follow live data (the time, CPU, memory, network, weather).

- **Make one:** Library > **New scene...** and pick a template (blank,
  digital clock, analog clock, ring clock, system monitor).
- **Edit one:** the **Edit** button on a scene card opens the editor. The
  [editor checklist](manual-tests-m7.md) walks through everything it can do.
- **Share one:** in the editor, Scene > **Export as .walrus file...**. To use
  one someone sent you, Library > **Import .walrus...**. A package is checked
  carefully when imported and never overwrites an existing scene.

Editor basics: click a layer to select it, drag it to move, use the corner
handles to scale and the round handle to rotate (Shift snaps and keeps
proportions). Ctrl+Z / Ctrl+Y undo and redo, Ctrl+S saves, Ctrl+D duplicates,
Ctrl+G groups, Delete removes, arrow keys nudge. Press the diamond next to a
property to animate it, move the timeline and change the value to add a
keyframe.

## Profiles

A profile is a saved copy of your settings. Save one while a set of monitors is
connected (for example the laptop docked) with *Switch in when exactly the
monitors connected now are connected* ticked: Walrus then switches to it by
itself whenever exactly those monitors are connected.

## Language, size and contrast

Settings > *Language and looks*: English or Dutch (or follow Windows),
interface size from 80% to 200%, and a high-contrast look. The editor's canvas
and layer list announce themselves to screen readers.

## Updates

Walrus never looks for updates unless you ask: Settings > *Updates*. Give the
address of an update information file and tick the box, or press **Check
now**. If a newer version exists, a link appears in the sidebar; nothing is
downloaded or installed by itself.

## Where things are

| What | Where |
| --- | --- |
| Settings, profiles, library, scenes you made | `%APPDATA%\Walrus` |
| Logs | `%LOCALAPPDATA%\Walrus\logs` |
| Crash reports | `%LOCALAPPDATA%\Walrus\crashes` (never sent anywhere) |
| Caches | `%LOCALAPPDATA%\Walrus\cache` |

## Trouble

- **No wallpaper after starting:** the host may be asleep because the display
  is off; move the mouse. Settings > The host shows whether it runs.
- **The settings file has an error:** the studio shows what is wrong and will
  not change the file until it is fixed (Settings > Open the settings folder).
- **Something crashed:** Settings > *Problems* lists the reports. *Copy a
  summary for a bug report* puts the version and host state on the clipboard.
  Reports hold the error, the code location and the end of the log, and no
  wallpapers or personal files.
- **Video does not play:** Walrus uses the video decoders Windows has
  (H.264 and HEVC usually work; some formats need a codec pack from the
  Microsoft Store).
