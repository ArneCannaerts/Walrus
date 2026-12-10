//! Writes each template as `<folder>/<name>/scene.json`, so tools that take a
//! scene file (`scene_cost`, the host) can be pointed at them.
//!
//! ```text
//! cargo run -p walrus-editor --example dump_templates -- <folder>
//! ```

fn main() {
    let Some(folder) = std::env::args().nth(1) else {
        eprintln!("usage: dump_templates <folder>");
        std::process::exit(2);
    };
    for template in walrus_editor::templates::catalogue() {
        let dir = std::path::Path::new(&folder).join(template.name.to_lowercase().replace(' ', "-"));
        std::fs::create_dir_all(&dir).expect("could not create the folder");
        std::fs::write(dir.join("scene.json"), template.build().to_json()).expect("could not write");
        println!("{}", dir.join("scene.json").display());
    }
}
