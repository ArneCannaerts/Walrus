# Manual tests: M10 (release polish, without effects and plugins)

Things only a person at the PC can check. Build the package first:

```powershell
tools\package.ps1
```

## Install and remove (ideally on a clean Windows 10 and a clean Windows 11 PC)

1. Unzip `dist\Walrus-<version>-windows-x64.zip` somewhere (not into the
   install folder) and double-click **Install Walrus.cmd**. It finishes
   without a UAC prompt and says where Walrus was installed
   (`%LOCALAPPDATA%\Programs\Walrus`).
2. **Walrus Studio** is in the Start menu. Windows settings > Apps lists
   *Walrus* with its version.
3. Open the studio, press **Start the host**: the wallpaper appears and a tray
   icon shows. Close the studio: the wallpaper stays.
4. Run the installer again while the studio is open: it refuses and says to
   close the studio. Close it and run it again: the host is stopped, the files
   are replaced and your settings and library are untouched.
5. Settings > *Start the Walrus host when I sign in*, sign out and in: the host
   starts by itself.
6. Remove it from Apps > Walrus > Uninstall: the host stops, the folder, the
   Start menu entry and the start-with-Windows entry are gone, and
   `%APPDATA%\Walrus` is still there. Running `uninstall.ps1 -RemoveData`
   (from a copy of the package) removes that too.

## Language and looks

7. Settings > Language: choose *Nederlands*. The sidebar, settings and host
   messages switch at once. Right-click the tray icon: the menu is Dutch
   (the studio tells the host to re-read the settings when you choose).
8. Choose *Same as Windows*: with Windows set to Dutch it is Dutch, with
   Windows set to another language it is English.
9. Move *Interface size* to 150% and let go: everything grows and stays
   usable at the minimum window size. Tick *High contrast*: text turns white
   and outlines get stronger.
10. With Narrator on (Win+Ctrl+Enter), Tab through Settings: each control is
    announced with its label. In the editor, the layer list rows announce the
    layer name and whether they are selected; the eye and lock toggles announce
    *Visible* / *Locked* and their state. (Editor content drawn on the canvas
    is not readable by a screen reader; the property panel is.)

## Problems

11. Settings > Problems says *No crashes recorded*. Press **Copy a summary for
    a bug report** and paste it somewhere: version, host state, monitors.
12. Force a crash of the host with a debug build (`walrus-host` in
    `target\debug` and a panic inserted for the test) or find one in the log:
    `%LOCALAPPDATA%\Walrus\crashes` gets a `crash-<time>-walrus-host.txt` with
    the message, the code location, a backtrace and the log's last lines, and
    Settings > Problems lists it. *Delete the reports* clears the list.

## Updates

13. Settings > Updates: with no address the **Check now** button is disabled and
    nothing is requested from the network (check with the Resource Monitor's
    network tab while the studio runs). Put an address that serves
    `{"version":"9.9.9","page":"https://example.org","notes":"Test"}` and press
    **Check now**: *Version 9.9.9 is available* appears in the sidebar and
    opens the page when clicked. An address that is not https or not found
    shows an error and changes nothing.

## Performance (with the displays on)

14. `tools\measure-host.ps1 -Scene <scene.json>` on each template (make them
    with `cargo run -p walrus-editor --example dump_templates -- <folder>`):
    write the numbers in `Research/Walrus - Performance and Profiling.md`.
    The earlier host memory question (about 200 MB against a few tens of MB
    planned) is still open and unchanged by M10.
