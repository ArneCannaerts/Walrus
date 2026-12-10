//! Walrus Studio: a separate program from the host. It edits the settings
//! file, asks the host to read it again, and shows what the host is doing.
//! Closing it costs the host nothing.

#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod app;
mod editor_page;
mod editor_preview;
mod editor_props;
mod host;
mod library;
mod library_page;
mod monitors_page;
mod settings_page;
mod state;
mod thumbs;
mod ui_util;
mod update;

use eframe::egui;

const USAGE: &str = "usage: walrus-studio [--config <file>] [--page monitors|library|settings] [--edit <scene folder> [--select <layer number>]...] [--screenshot <png>]
  --sandbox <dir>  keep settings, library and studio state in <dir> instead of %APPDATA%/Walrus (for trying things out)";

struct Options {
    config: Option<std::path::PathBuf>,
    sandbox: Option<std::path::PathBuf>,
    page: app::Page,
    edit: Option<std::path::PathBuf>,
    select: Vec<u32>,
    screenshot: Option<std::path::PathBuf>,
}

fn parse_args() -> Result<Options, String> {
    let mut o = Options { config: None, sandbox: None, page: app::Page::Monitors, edit: None, select: Vec::new(), screenshot: None };
    let mut it = std::env::args().skip(1);
    while let Some(arg) = it.next() {
        match arg.as_str() {
            "--config" => o.config = Some(it.next().ok_or("--config needs a file")?.into()),
            "--sandbox" => o.sandbox = Some(it.next().ok_or("--sandbox needs a folder")?.into()),
            "--edit" => o.edit = Some(it.next().ok_or("--edit needs a scene folder")?.into()),
            "--select" => {
                o.select.push(it.next().ok_or("--select needs a layer number")?.parse().map_err(|_| "--select needs a layer number")?)
            }
            "--screenshot" => o.screenshot = Some(it.next().ok_or("--screenshot needs a file")?.into()),
            "--page" => {
                o.page = match it.next().ok_or("--page needs a name")?.as_str() {
                    "monitors" => app::Page::Monitors,
                    "library" => app::Page::Library,
                    "settings" => app::Page::Settings,
                    other => return Err(format!("unknown page {other:?}")),
                }
            }
            "-h" | "--help" => return Err(String::new()),
            other => return Err(format!("unknown argument {other:?}")),
        }
    }
    Ok(o)
}

fn main() -> eframe::Result {
    let options = match parse_args() {
        Ok(o) => o,
        Err(message) => {
            if !message.is_empty() {
                eprintln!("{message}");
            }
            eprintln!("{USAGE}");
            std::process::exit(2);
        }
    };
    tracing_subscriber::fmt()
        .with_env_filter(tracing_subscriber::EnvFilter::try_from_default_env().unwrap_or_else(|_| "warn".into()))
        .init();
    let native = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("Walrus Studio")
            .with_inner_size([1100.0, 720.0])
            .with_min_inner_size([760.0, 520.0]),
        ..Default::default()
    };
    eframe::run_native(
        "Walrus Studio",
        native,
        Box::new(move |cc| {
            Ok(Box::new(app::App::new(
                cc,
                options.config,
                options.sandbox,
                options.page,
                options.edit.map(|f| (f, options.select)),
                options.screenshot,
            )))
        }),
    )
}
