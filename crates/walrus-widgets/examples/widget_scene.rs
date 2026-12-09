//! Writes a scene with widget designs, for trying them in the host or for
//! measuring with `scene_cost`.
//!
//! ```text
//! cargo run -p walrus-widgets --example widget_scene -- <out.json> [design ...]
//! ```
//!
//! Designs: digital, digital-seconds, analog, analog-smooth, stacked, rings,
//! rings-smooth, world, date, weather, system. Without names, a mix of them is
//! laid out on a 1920 x 1080 canvas.

use glam::Vec2;
use walrus_scene::SceneDocument;
use walrus_widgets::designs::{City, Design, Spec, insert};

fn design(name: &str) -> Option<Design> {
    Some(match name {
        "digital" => Design::Digital { seconds: false, date: true },
        "digital-seconds" => Design::Digital { seconds: true, date: true },
        "analog" => Design::Analog { smooth: false, numerals: true },
        "analog-smooth" => Design::Analog { smooth: true, numerals: false },
        "stacked" => Design::Stacked,
        "rings" => Design::Rings { smooth: false },
        "rings-smooth" => Design::Rings { smooth: true },
        "world" => Design::World {
            cities: vec![City::new("Brussels", "Europe/Brussels"), City::new("New York", "America/New_York"), City::new("Tokyo", "Asia/Tokyo")],
        },
        "date" => Design::DateTile,
        "weather" => Design::Weather { city: "Brussels".into(), units: walrus_scene::bind::Units::Metric },
        "system" => Design::System,
        _ => return None,
    })
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let Some(out) = args.first() else {
        eprintln!("usage: widget_scene <out.json> [design ...]");
        std::process::exit(2);
    };
    let names: Vec<&str> = if args.len() > 1 {
        args[1..].iter().map(String::as_str).collect()
    } else {
        vec!["digital-seconds", "analog-smooth", "rings", "system"]
    };
    let mut doc = SceneDocument::new(1920, 1080);
    doc.canvas.background = walrus_core::Color::parse_hex("#101319").unwrap();
    let count = names.len() as f32;
    for (i, name) in names.iter().enumerate() {
        let Some(design) = design(name) else {
            eprintln!("unknown design {name:?}");
            std::process::exit(2);
        };
        let spec = Spec::new(design);
        let at = Vec2::new(1920.0 * (i as f32 + 0.5) / count, 540.0);
        insert(&spec, &doc, at).apply(&mut doc).expect("a valid widget");
    }
    std::fs::write(out, doc.to_json()).expect("write the scene");
    println!("wrote {} node(s) to {out}", doc.nodes.len());
}
