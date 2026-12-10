# Manual tests: M6 (studio, part 1)

Things only a person at the PC can check, with the displays on. Build first:

```powershell
cargo build --release -p walrus-host -p walrus-studio
```

Run `target\release\walrus-studio.exe`. To try things without touching the real
settings, add `--sandbox <folder>` (settings, library and studio state then live
in that folder).

## Host link

1. Start the studio with the host not running. The sidebar says "The host is
   not running". Press **Start the host**; within a few seconds it says "The
   host is running" and your wallpaper appears.
2. Press **Pause** in the sidebar: animation stops, the tray icon agrees.
   **Resume** brings it back.
3. Settings > The host > **Close the host**: the wallpaper goes away and the
   sidebar says the host is not running.

## Monitors

4. The map shows every monitor in the position Windows arranges them, each with
   a picture of what it shows.
5. Click a monitor: its name and size appear below. Choose a picture in
   Library, press **Set**: only that monitor changes, within a second, with no
   flicker on the others.
6. Try each fit (Fill, Fit, Stretch, Center, Tile) and drag the focus point;
   the wallpaper changes after you let go of the slider.
7. Create a group (Span) with two monitors and give it one wide picture: it
   runs across both. Switch to Mirror: the same picture on each. Remove the
   group: both go back to their own settings.
8. With a Span group set to "their real size", enter positions in millimetres
   and check the picture lines up across the bezels.

## Library

9. **Add files** (a picture and a video), **Add folder**, and drag a picture
   onto the window. Each appears; videos show a grey tile.
10. **New clock or widget**: make one of each design. Thumbnails show the
    clock; **Set** puts it on the wallpaper and it ticks.
11. **Remove from the library** on a file you added does not delete the file.

## Settings

12. **While a window covers the wallpaper**: open a maximized window over an
    animated scene; the host's CPU drops to zero (Task Manager). Uncheck it
    and the scene keeps drawing under the window.
13. **Battery**: with "Whenever the PC runs on battery" on, unplug a laptop;
    the sidebar shows "Paused: the PC runs on battery". Plug in; it resumes.
14. **Highest frame rate**: set 30 with a smooth scene; check the motion looks
    like 30 fps.
15. **Start with Windows**: tick it, sign out and in; only the host starts. Untick
    it and confirm the entry is gone (`reg query HKCU\Software\Microsoft\Windows\CurrentVersion\Run`).
16. **Profiles**: save the current settings as a profile with "switch in when
    exactly these monitors are connected". Unplug or disable one monitor: the
    host uses the other settings (sidebar shows the profile name while it
    matches). Reconnect: it switches back.

## Safety

17. Break `settings.toml` by hand (for example `max_fps = 2`). The studio shows
    why; the host keeps showing the previous wallpaper; the studio refuses to
    overwrite the file. Fix it and the banner clears.
18. A settings file you wrote with comments: after the studio saves once, a
    `settings.toml.bak` holds the original.
