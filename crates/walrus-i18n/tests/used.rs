//! Every translated sentence must still be in the code. A sentence that was
//! reworded leaves its old translation behind and the screen silently goes
//! back to English; this catches that.

use std::path::{Path, PathBuf};

fn sources(dir: &Path, out: &mut Vec<PathBuf>) {
    for entry in std::fs::read_dir(dir).unwrap().flatten() {
        let path = entry.path();
        if path.is_dir() {
            if path.file_name().is_some_and(|n| n != "target" && n != "tests") {
                sources(&path, out);
            }
        } else if path.extension().is_some_and(|e| e == "rs") {
            out.push(path);
        }
    }
}

#[test]
fn every_dutch_key_appears_in_the_code() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let mut files = Vec::new();
    sources(&root.join("apps"), &mut files);
    sources(&root.join("crates"), &mut files);
    let code: String =
        files.iter().filter(|f| !f.ends_with("walrus-i18n/src/lib.rs")).map(|f| std::fs::read_to_string(f).unwrap()).collect();
    let mut missing = Vec::new();
    for key in walrus_i18n::dutch_keys() {
        // As written in Rust source: quotes and backslashes escaped.
        let literal = format!("\"{}\"", key.replace('\\', "\\\\").replace('"', "\\\""));
        if !code.contains(&literal) {
            missing.push(key);
        }
    }
    assert!(missing.is_empty(), "translations whose English text is no longer in the code: {missing:#?}");
}
