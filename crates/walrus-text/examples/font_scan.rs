//! Times loading the system font list and a first layout.
fn main() {
    let t = std::time::Instant::now();
    let mut e = walrus_text::TextEngine::with_system_fonts();
    let loaded = t.elapsed();
    let style = walrus_text::TextStyle {
        family: "sans-serif".into(),
        weight: 400,
        italic: false,
        size: 48.0,
        line_height: 1.2,
        align: walrus_text::Align::Left,
        wrap_width: None,
    };
    let t = std::time::Instant::now();
    let layout = e.layout("12:34 Tuesday", &style);
    println!("fonts {loaded:?}, first layout {:?}, size {:?}, {e:?}", t.elapsed(), layout.size);
}
