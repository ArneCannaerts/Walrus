# ADR 0011: M10 release polish (the parts that do not depend on M8 or M9)

Status: accepted, 2026-12-10

## Context

M10 is installer and updater, autostart, local crash reports, localization,
an accessibility pass, documentation and a performance pass. Effects (M8) and
plugins (M9) are not built yet, so what depends on them (their documentation,
sample plugins, effect cost budgets) waits. Everything here is studio and
tooling; the host changes only by a crash hook and a translated tray menu.

## Decisions

### Install without an installer framework

The plan allowed any free tool. WiX and Inno Setup are free but are external
toolchains this project would have to carry and that cannot be built or tested
on the machines used here. A PowerShell script does the same for a per-user
install with nothing to install first:

- `tools/package.ps1` builds the release programs and makes
  `Walrus-<version>-windows-x64.zip` with a SHA-256 file.
- `install.ps1` copies the programs to `%LOCALAPPDATA%\Programs\Walrus`, adds a
  Start menu shortcut, registers under *Apps & features* (current user), and
  optionally the start-with-Windows entry. It stops a running host first and
  refuses while the studio is open. Re-running it updates; user data is never
  touched. No administrator rights are needed.
- `uninstall.ps1` reverses that; settings, library and scenes stay unless
  `-RemoveData`.
- `Install Walrus.cmd` runs the script with the execution policy bypassed for
  that one process only.

The scripts were run against a scratch folder (install, update in place,
uninstall). Registry, shortcut and autostart paths, and a clean Windows 10 and
11 machine, are in `docs/manual-tests-m10.md`. An MSI or signed installer
remains possible later; it would need a code-signing certificate, which costs
money, and unsigned installers trigger SmartScreen either way.

### The update check is opt-in and never installs

Walrus does not phone home. Settings > Updates has a switch (off) and an
address. With both set the studio downloads one small JSON file at most once a
day (`{ "version", "page", "notes" }`, 64 KB limit, https only, on a thread),
compares version numbers and shows a link in the sidebar. The page must be an
https address; downloading and installing stay with the user. There is no
auto-update: an updater that replaces executables needs signature checking to
be safe, and that needs a signing key the project does not have.

### Crash reports are local text files

`walrus-diag` installs a panic hook (the release profile aborts on panic, and
the hook runs first). It writes `%LOCALAPPDATA%\Walrus\crashes\crash-<time>-<program>.txt`
with the program and version, time, thread, message, code location, backtrace
and the last 60 log lines, and keeps the newest ten. Nothing is sent. The
studio lists them in Settings > Problems with open, delete and a copyable
summary. A hard crash that does not panic (a driver fault) leaves no report;
Windows' own Event Viewer has those.

### Translations: English is the key

`walrus-i18n` provides `t("English text")` and `tf("… {} …", &[args])`. A missing
translation shows the English, so a screen can be translated in part and the
code stays readable. Catalogues are TOML files compiled in (`locales/nl.toml`
now; a language is one file plus a `Language` and `Lang` variant). The language
is `[ui] language = "auto" | "english" | "dutch"` in the settings file, so the
host can use it for the tray menu; auto follows `GetUserDefaultLocaleName`.
Dates and month names already come from Windows (ADR 0006/0008).

Tests: every Dutch entry keeps its placeholders, is not empty or identical to
its key, and still appears as a string literal somewhere in the code (so a
reworded English text cannot silently lose its translation).

Translated so far: the sidebar and host summary, the whole Settings page
(including this milestone's cards) and the tray menu. The monitors page,
library and editor are still English; they are mechanical to convert (wrap each
literal) and the catalogue grows as they are. This is a deliberate first step,
not a finished localization.

### Accessibility

- eframe's `accesskit` feature is on, so egui widgets reach screen readers
  (UI Automation) with their labels.
- The editor draws its layer rows, visibility and lock toggles and the canvas
  itself; these now report a role, label and state (list item, checkbox,
  canvas). The canvas content cannot be read to a screen reader, but every
  edit it offers is reachable in the property panel, the layer list and the
  keyboard (arrow keys nudge, Ctrl shortcuts).
- Settings > *Interface size* (80% to 200%) and *High contrast* (white text,
  black panels, strong outlines), stored in `studio.toml`.

Not done: a keyboard way to move through the layer list and canvas objects
(arrow-key selection), and a screen-reader pass with real users. Both are in
`docs/manual-tests-m10.md` as things to try.

### Performance pass

The templates run at 0.01 to 0.4 ms of CPU and 0.05 to 0.43 ms of GPU per
frame at 1080p (table in `Research/Walrus - Performance and Profiling.md`).
No change was needed. The host's idle memory (about 200 MB against a few tens of MB planned)
is the open question with Arne and is unchanged; M10 adds one panic hook, one
small struct for the tray labels and one catalogue parsed on first use (a few
kilobytes of strings, parsed in the host only for the tray menu).

## Not done (waits for M8/M9, or needs something this machine cannot do)

- Documentation of effects, shader packages and plugins.
- Clean-machine install tests, signed installer, MSI.
- Translating the remaining studio pages.
- Real-world screen reader testing.
