//! walrus-host: the always-running Walrus process.
//!
//! Shows wallpapers behind the desktop icons on every monitor and lives in the
//! tray. Settings are read from `%APPDATA%\Walrus\settings.toml`; logs go to
//! `%LOCALAPPDATA%\Walrus\logs\host.log`.

// No console window in release builds; `--list-monitors` attaches to the
// console it was started from instead.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

#[cfg(windows)]
mod engine;
#[cfg(windows)]
mod images;
#[cfg(windows)]
mod scenes;
#[cfg(windows)]
mod text;
#[cfg(windows)]
mod videos;

#[cfg(not(windows))]
fn main() {
    eprintln!("walrus-host only runs on Windows");
}

#[cfg(windows)]
fn main() -> std::process::ExitCode {
    use std::process::ExitCode;
    walrus_platform::shell::attach_parent_console();
    let args: Vec<String> = std::env::args().skip(1).collect();
    let options = match Options::parse(&args) {
        Ok(o) => o,
        Err(msg) => {
            eprintln!("{msg}\n\n{USAGE}");
            return ExitCode::from(2);
        }
    };
    match run(options) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            tracing::error!("{e:#}");
            eprintln!("walrus-host: {e:#}");
            ExitCode::FAILURE
        }
    }
}

#[cfg(windows)]
const USAGE: &str = "usage: walrus-host [--config <file>] [--log-level <filter>]
       walrus-host --list-monitors
       walrus-host --quit

  --config <file>       settings file (default: %APPDATA%\\Walrus\\settings.toml)
  --log-level <filter>  e.g. debug, or info,walrus_host=trace (default: info)
  --list-monitors       print a [[monitor]] entry for each connected monitor
  --quit                ask the running walrus-host to exit
  --ignore-occlusion    keep animating under covering windows (for measurements)";

#[cfg(windows)]
#[derive(Debug, Default)]
struct Options {
    config: Option<std::path::PathBuf>,
    log_level: Option<String>,
    list_monitors: bool,
    quit: bool,
    ignore_occlusion: bool,
}

#[cfg(windows)]
impl Options {
    fn parse(args: &[String]) -> Result<Self, String> {
        let mut o = Options::default();
        let mut it = args.iter();
        while let Some(a) = it.next() {
            match a.as_str() {
                "--config" => o.config = Some(it.next().ok_or("--config needs a file")?.into()),
                "--log-level" => o.log_level = Some(it.next().ok_or("--log-level needs a filter")?.clone()),
                "--list-monitors" => o.list_monitors = true,
                "--quit" => o.quit = true,
                "--ignore-occlusion" => o.ignore_occlusion = true,
                "-h" | "--help" => return Err("Walrus wallpaper host".into()),
                other => return Err(format!("unknown argument: {other}")),
            }
        }
        Ok(o)
    }
}

#[cfg(windows)]
fn run(options: Options) -> anyhow::Result<()> {
    use anyhow::Context;
    use walrus_platform::shell;

    walrus_platform::enable_per_monitor_dpi_awareness();
    if options.list_monitors {
        return list_monitors();
    }
    if options.quit {
        if !shell::request_quit() {
            println!("walrus-host is not running");
        }
        return Ok(());
    }

    let config_file = match options.config {
        Some(p) => std::path::absolute(p)?,
        None => shell::roaming_app_data()?.join("Walrus").join("settings.toml"),
    };
    let local = shell::local_app_data()?.join("Walrus");
    let log_dir = local.join("logs");
    init_logging(&log_dir, options.log_level.as_deref().unwrap_or("info"))?;
    walrus_diag::Reporter {
        program: "walrus-host",
        version: env!("CARGO_PKG_VERSION"),
        dir: local.join("crashes"),
        log: Some(log_dir.join("host.log")),
    }
    .install();
    tracing::info!("Walrus {} starting; settings: {}", env!("CARGO_PKG_VERSION"), config_file.display());

    let Some(_instance) = shell::SingleInstance::acquire("Walrus.Host").context("single-instance check failed")? else {
        tracing::info!("another walrus-host is already running; exiting");
        return Ok(());
    };
    let scene_cache = local.join("cache").join("scenes");
    let engine_options = engine::Options { ignore_occlusion: options.ignore_occlusion };
    engine::Engine::new(engine::Paths { config_file, scene_cache }, engine_options)?.run()
}

/// Prints ready-to-paste `[[monitor]]` tables.
#[cfg(windows)]
fn list_monitors() -> anyhow::Result<()> {
    let monitors = walrus_platform::monitors::enumerate_monitors()?;
    let entries = monitors.iter().map(walrus_config::MonitorEntry::for_monitor).collect();
    let file = walrus_config::Config { monitors: entries, ..Default::default() };
    let mut text = toml::to_string(&file)?;
    // Only the monitor tables are useful to paste.
    if let Some(i) = text.find("[[monitor]]") {
        text = text.split_off(i);
    }
    for m in &monitors {
        println!(
            "# {}: {}x{} at ({}, {}), {} dpi, {:.0} Hz{}",
            m.name,
            m.desktop_rect.width,
            m.desktop_rect.height,
            m.desktop_rect.x,
            m.desktop_rect.y,
            m.dpi,
            m.refresh_hz,
            if m.primary { ", primary" } else { "" }
        );
    }
    println!("\n{text}");
    Ok(())
}

/// Logs to `host.log` (previous run kept as `host.old.log`), and to stderr in
/// debug builds. Panics are logged before the process aborts.
#[cfg(windows)]
fn init_logging(dir: &std::path::Path, filter: &str) -> anyhow::Result<()> {
    use anyhow::Context;
    use tracing_subscriber::EnvFilter;
    use tracing_subscriber::layer::SubscriberExt;
    use tracing_subscriber::util::SubscriberInitExt;

    std::fs::create_dir_all(dir).with_context(|| format!("could not create {}", dir.display()))?;
    let log = dir.join("host.log");
    let _ = std::fs::rename(&log, dir.join("host.old.log"));
    let file = std::fs::File::create(&log).with_context(|| format!("could not create {}", log.display()))?;
    let filter = EnvFilter::try_new(format!("{filter},wgpu_core=warn,wgpu_hal=warn,naga=warn")).context("bad --log-level")?;
    let file_layer = tracing_subscriber::fmt::layer().with_ansi(false).with_writer(std::sync::Mutex::new(file));
    let stderr_layer = cfg!(debug_assertions).then(|| tracing_subscriber::fmt::layer().with_writer(std::io::stderr));
    tracing_subscriber::registry().with(filter).with(file_layer).with(stderr_layer).init();

    let default_hook = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        tracing::error!("panic: {info}\n{}", std::backtrace::Backtrace::force_capture());
        default_hook(info);
    }));
    Ok(())
}
