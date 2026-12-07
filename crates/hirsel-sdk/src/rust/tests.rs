use super::write_kernel;
use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};

fn rust_sources(root: &Path) -> BTreeSet<PathBuf> {
    let mut directories = vec![root.join("src")];
    let mut files = BTreeSet::new();
    while let Some(directory) = directories.pop() {
        for entry in fs::read_dir(directory).unwrap() {
            let entry = entry.unwrap();
            let path = entry.path();
            if entry.file_type().unwrap().is_dir() {
                directories.push(path);
            } else if path.extension().is_some_and(|ext| ext == "rs") {
                files.insert(path.strip_prefix(root).unwrap().to_owned());
            }
        }
    }
    files
}

fn edition<'a>(manifest: &'a str, section: &str) -> &'a str {
    let mut lines = manifest.lines().map(str::trim);
    lines.by_ref().find(|line| *line == section).unwrap();
    lines
        .take_while(|line| !line.starts_with('['))
        .find(|line| line.starts_with("edition"))
        .unwrap()
}

fn lints(manifest: &str) -> Vec<&str> {
    let mut in_lints = false;
    manifest
        .lines()
        .map(str::trim)
        .filter(|line| {
            if line.starts_with('[') && line.ends_with(']') {
                in_lints = *line == "[lints]" || line.starts_with("[lints.");
            }
            in_lints && !line.is_empty() && !line.starts_with('#')
        })
        .collect()
}

#[test]
fn published_kernel_matches_workspace_sources_and_lints() {
    let workspace_manifest = fs::read_to_string("../../Cargo.toml").unwrap();
    let workspace_edition = edition(&workspace_manifest, "[workspace.package]");
    let parent = tempfile::tempdir().unwrap();
    let frame = include_bytes!("../../../../core/programs/runner/frame-schema.bin");
    let written = parent
        .path()
        .join(write_kernel(frame, parent.path()).unwrap());

    for (name, output) in [
        ("hirsel-client", written.clone()),
        ("hirsel-client-tap", written.join("tap")),
    ] {
        let source = Path::new("..").join(name);
        assert_eq!(rust_sources(&output), rust_sources(&source), "{name}");
        let source = fs::read_to_string(source.join("Cargo.toml")).unwrap();
        let output = fs::read_to_string(output.join("Cargo.toml")).unwrap();
        assert_eq!(
            edition(&source, "[package]"),
            "edition.workspace = true",
            "{name}"
        );
        assert_eq!(edition(&output, "[package]"), workspace_edition, "{name}");
        assert_eq!(lints(&output), lints(&source), "{name}");
    }
}
