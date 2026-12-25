//! House rule: no em dash anywhere in the project's own text.

use std::path::{Path, PathBuf};

const EM_DASH: char = match char::from_u32(0x2014) {
    Some(c) => c,
    None => panic!(),
};

fn collect(path: &Path, files: &mut Vec<PathBuf>) {
    if path.is_dir() {
        for entry in std::fs::read_dir(path).unwrap() {
            collect(&entry.unwrap().path(), files);
        }
    } else if path.extension().is_some_and(|e| {
        ["rs", "toml", "md", "yml", "sh", "ps1", "sql"]
            .iter()
            .any(|known| e == *known)
    }) {
        files.push(path.to_path_buf());
    }
}

#[test]
fn sources_and_documents_have_no_em_dash() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let mut files = Vec::new();
    // Third-party code under vendor/ keeps its own text.
    for part in [
        "src",
        "tests",
        ".github",
        "language",
        "crates/serenya-audio",
        "crates/serenya-dsp",
        "crates/serenya-store",
        "README.md",
        "docs",
        "config.example.yml",
        "Cargo.toml",
        "deny.toml",
    ] {
        let path = root.join(part);
        assert!(path.exists(), "{part} does not exist");
        collect(&path, &mut files);
    }
    assert!(files.len() > 50, "only {} files looked at", files.len());
    let offending: Vec<_> = files
        .iter()
        .filter(|file| std::fs::read_to_string(file).is_ok_and(|text| text.contains(EM_DASH)))
        .collect();
    assert!(offending.is_empty(), "em dash in {offending:?}");
}
