//! Crash reports that stay on the PC.
//!
//! When a Walrus program panics it writes a short text file to the crash
//! folder: what it was, which version, when, where in the code, a backtrace
//! and the last lines of its log. The user can read the file, delete it, or
//! attach it to a bug report. Nothing is sent anywhere.

use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

/// How many reports are kept; older ones are deleted when a new one is written.
pub const KEEP: usize = 10;

/// How many lines of the log go into a report.
const LOG_LINES: usize = 60;

/// Where a program writes its reports, and what to say about it.
#[derive(Clone, Debug)]
pub struct Reporter {
    /// `walrus-host` or `walrus-studio`.
    pub program: &'static str,
    pub version: &'static str,
    pub dir: PathBuf,
    /// The program's log file, whose last lines are copied into the report.
    pub log: Option<PathBuf>,
}

impl Reporter {
    /// Makes panics write a report, then carry on as they did before.
    pub fn install(self) {
        let previous = std::panic::take_hook();
        std::panic::set_hook(Box::new(move |info| {
            // A report must never make a crash worse: ignore every failure.
            let place = info.location().map(|l| format!("{}:{}:{}", l.file(), l.line(), l.column())).unwrap_or_default();
            let payload = info.payload();
            let message = payload
                .downcast_ref::<&str>()
                .map(|s| (*s).to_owned())
                .or_else(|| payload.downcast_ref::<String>().cloned())
                .unwrap_or_else(|| "(no message)".to_owned());
            let thread = std::thread::current().name().unwrap_or("unnamed").to_owned();
            let backtrace = std::backtrace::Backtrace::force_capture().to_string();
            let _ = self.write(&message, &place, &thread, &backtrace);
            previous(info);
        }));
    }

    /// Writes one report and trims the folder. Returns the file written.
    pub fn write(&self, message: &str, place: &str, thread: &str, backtrace: &str) -> std::io::Result<PathBuf> {
        std::fs::create_dir_all(&self.dir)?;
        let now = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default();
        let mut text = String::new();
        let _ = writeln!(text, "Walrus crash report");
        let _ = writeln!(text, "program: {} {}", self.program, self.version);
        let _ = writeln!(text, "time: {} UTC", utc(now.as_secs()));
        let _ = writeln!(text, "system: {} {}", std::env::consts::OS, std::env::consts::ARCH);
        let _ = writeln!(text, "thread: {thread}");
        let _ = writeln!(text, "panic: {message}");
        let _ = writeln!(text, "at: {place}");
        let _ = writeln!(text, "\nbacktrace:\n{backtrace}");
        if let Some(lines) = self.log.as_deref().and_then(|p| tail(p, LOG_LINES)) {
            let _ = writeln!(text, "\nlast lines of the log:\n{lines}");
        }
        let file = self.dir.join(format!("crash-{}-{}.txt", now.as_secs(), self.program));
        std::fs::write(&file, text)?;
        prune(&self.dir, KEEP);
        Ok(file)
    }
}

/// A report on disk.
#[derive(Clone, Debug, PartialEq)]
pub struct Report {
    pub file: PathBuf,
    /// Seconds since 1970, from the file name.
    pub when: u64,
    /// The `panic:` line.
    pub summary: String,
}

/// The reports in `dir`, newest first.
pub fn list(dir: &Path) -> Vec<Report> {
    let Ok(entries) = std::fs::read_dir(dir) else { return Vec::new() };
    let mut out: Vec<Report> = entries
        .filter_map(Result::ok)
        .filter_map(|e| {
            let name = e.file_name().to_string_lossy().into_owned();
            let rest = name.strip_prefix("crash-")?.strip_suffix(".txt")?;
            let when = rest.split('-').next()?.parse().ok()?;
            let text = std::fs::read_to_string(e.path()).unwrap_or_default();
            let summary = text.lines().find_map(|l| l.strip_prefix("panic: ")).unwrap_or("").to_owned();
            Some(Report { file: e.path(), when, summary })
        })
        .collect();
    out.sort_by(|a, b| b.when.cmp(&a.when).then_with(|| b.file.cmp(&a.file)));
    out
}

/// Deletes all but the newest `keep` reports.
pub fn prune(dir: &Path, keep: usize) {
    for r in list(dir).into_iter().skip(keep) {
        let _ = std::fs::remove_file(r.file);
    }
}

/// Deletes every report.
pub fn clear(dir: &Path) {
    prune(dir, 0);
}

/// The last `n` lines of a text file, if it can be read.
fn tail(file: &Path, n: usize) -> Option<String> {
    // Logs are small (one run each), so reading all of it is fine; cap it anyway.
    let bytes = std::fs::read(file).ok()?;
    let start = bytes.len().saturating_sub(256 * 1024);
    let text = String::from_utf8_lossy(&bytes[start..]);
    let lines: Vec<&str> = text.lines().collect();
    Some(lines[lines.len().saturating_sub(n)..].join("\n"))
}

/// `2026-12-10 14:03:09` for a time in seconds since 1970.
pub fn utc(secs: u64) -> String {
    let days = (secs / 86_400) as i64;
    let rest = secs % 86_400;
    // Civil-from-days (Howard Hinnant's algorithm), valid for the whole range we care about.
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    format!("{year:04}-{month:02}-{day:02} {:02}:{:02}:{:02}", rest / 3600, rest % 3600 / 60, rest % 60)
}

/// "3 minutes ago" for the studio's list.
pub fn ago(now: Duration, then: u64) -> String {
    let secs = now.as_secs().saturating_sub(then);
    match secs {
        0..=59 => "just now".to_owned(),
        60..=3599 => format!("{} min ago", secs / 60),
        3600..=86_399 => format!("{} h ago", secs / 3600),
        _ => format!("{} days ago", secs / 86_400),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scratch(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("walrus-diag-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        dir
    }

    #[test]
    fn dates_are_right() {
        assert_eq!(utc(0), "1970-01-01 00:00:00");
        assert_eq!(utc(951_782_400), "2000-02-29 00:00:00");
        assert_eq!(utc(1_781_049_789), "2026-06-10 00:03:09");
        assert_eq!(utc(1_798_761_599), "2026-12-31 23:59:59");
    }

    #[test]
    fn a_report_says_what_happened_and_includes_the_log() {
        let dir = scratch("write");
        std::fs::create_dir_all(&dir).unwrap();
        let log = dir.join("host.log");
        let lines: Vec<String> = (0..100).map(|i| format!("line {i}")).collect();
        std::fs::write(&log, lines.join("\n")).unwrap();
        let reporter = Reporter { program: "walrus-host", version: "1.2.3", dir: dir.join("crashes"), log: Some(log) };
        let file = reporter.write("index out of bounds", "src/x.rs:1:2", "render", "frame 0\nframe 1").unwrap();
        let text = std::fs::read_to_string(file).unwrap();
        assert!(text.contains("program: walrus-host 1.2.3") && text.contains("panic: index out of bounds"));
        assert!(text.contains("at: src/x.rs:1:2") && text.contains("thread: render") && text.contains("frame 1"));
        assert!(text.contains("line 99") && text.contains("line 40") && !text.contains("line 39\n"), "the last 60 lines of the log");
        let found = list(&dir.join("crashes"));
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].summary, "index out of bounds");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn only_the_newest_reports_are_kept_and_strangers_are_left_alone() {
        let dir = scratch("prune");
        std::fs::create_dir_all(&dir).unwrap();
        for t in 1000..1015u64 {
            std::fs::write(dir.join(format!("crash-{t}-walrus-host.txt")), format!("panic: p{t}\n")).unwrap();
        }
        std::fs::write(dir.join("notes.txt"), "mine").unwrap();
        prune(&dir, KEEP);
        let left = list(&dir);
        assert_eq!(left.len(), KEEP);
        assert_eq!(left[0].when, 1014, "newest first");
        assert_eq!(left.last().unwrap().when, 1005);
        assert!(dir.join("notes.txt").exists());
        clear(&dir);
        assert!(list(&dir).is_empty() && dir.join("notes.txt").exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_missing_folder_is_just_empty_and_a_hook_survives_a_bad_path() {
        assert!(list(Path::new("definitely/not/here")).is_empty());
        let reporter = Reporter { program: "x", version: "0", dir: PathBuf::from("Z:/no/such/drive/crashes"), log: None };
        assert!(reporter.write("m", "p", "t", "b").is_err(), "reports the failure to the caller, which the hook ignores");
    }

    #[test]
    fn ago_reads_naturally() {
        let now = Duration::from_secs(100_000);
        assert_eq!(ago(now, 99_990), "just now");
        assert_eq!(ago(now, 99_000), "16 min ago");
        assert_eq!(ago(now, 90_000), "2 h ago");
        assert_eq!(ago(now, 0), "1 days ago");
    }
}
