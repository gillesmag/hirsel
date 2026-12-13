use super::Error;
use super::sdk_outputs::{Outputs, Publish};
use hirsel_sdk::Describe;
use serde_json::json;
use std::{
    collections::BTreeMap,
    fs,
    path::{Path, PathBuf},
};

/// A TypeScript output written by the real atomic publisher.
struct Ts(PathBuf);

impl Publish for Ts {
    fn path(&self) -> &Path {
        &self.0
    }

    fn write(&self, describe: &Describe) -> Result<(), Error> {
        hirsel_sdk::write_with_frame(describe, hirsel_bundled::FRAME_SCHEMA, &self.0)
    }
}

/// A release whose identity and executable digest are both `byte` repeated.
fn release(byte: u8) -> ([u8; 32], Describe) {
    let describe = Describe {
        digest: vec![byte; 32],
        target: "x86_64-unknown-linux-gnu".into(),
        n_place: 1024,
        revision: vec![2; 32],
        exported: Vec::new(),
        tables: Vec::new(),
        bindings: Vec::new(),
        hooks: Vec::new(),
        host_entries: Vec::new(),
        sizing: None,
    };
    ([byte; 32], describe)
}

/// Every file of an output tree, by relative path.
fn tree(root: &Path) -> BTreeMap<PathBuf, Vec<u8>> {
    let mut files = BTreeMap::new();
    let mut directories = vec![root.to_owned()];
    while let Some(dir) = directories.pop() {
        for entry in fs::read_dir(dir).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                directories.push(path);
            } else {
                let bytes = fs::read(&path).unwrap();
                files.insert(path.strip_prefix(root).unwrap().to_owned(), bytes);
            }
        }
    }
    files
}

/// The release digest the generated binding embeds.
fn embedded(root: &Path) -> u8 {
    let entries = fs::read_to_string(root.join("entries.js")).unwrap();
    let start = entries.find("digest:Uint8Array.from([").unwrap() + 24;
    let first = entries[start..].split(',').next().unwrap();
    first.parse().unwrap()
}

#[test]
fn returning_to_a_release_restores_every_output_after_a_partial_write() {
    let dir = tempfile::tempdir().unwrap();
    // The failing output is second, so the first already holds the newer release.
    let outputs = [
        Ts(dir.path().join("sdk/one")),
        Ts(dir.path().join("sdk/two")),
    ];
    let (a, b) = (release(0xa1), release(0xb2));
    let hex = |(identity, _): &([u8; 32], Describe)| hirsel_core_ids::hex::encode(identity);
    let mut state = Outputs::new(outputs.len());

    assert!(state.publish(&outputs, a.0, &a.1).is_empty());
    assert!(state.complete());
    let second_at_a = tree(&outputs[1].0);

    // A stray file makes the publisher refuse the second output.
    let stray = outputs[1].0.join("notes.txt");
    fs::write(&stray, "kept").unwrap();
    let failures = state.publish(&outputs, b.0, &b.1);
    assert_eq!(failures.len(), 1);
    assert_eq!(failures[0]["output"], outputs[1].0.display().to_string());
    assert_eq!(embedded(&outputs[0].0), 0xb2);
    fs::remove_file(&stray).unwrap();
    // The refused output still holds exactly its previous binding.
    assert_eq!(tree(&outputs[1].0), second_at_a);
    let status = state.status(&outputs);
    assert_eq!(status[0]["identity"], hex(&b));
    assert!(status[0]["failure"].is_null());
    assert_eq!(status[1]["identity"], hex(&a));
    assert!(status[1]["failure"].is_string());

    assert!(state.publish(&outputs, a.0, &a.1).is_empty());
    assert_eq!(embedded(&outputs[0].0), 0xa1);
    assert_eq!(embedded(&outputs[1].0), 0xa1);
    assert_eq!(
        state.status(&outputs),
        json!([
            {"output": outputs[0].0.display().to_string(), "identity": hex(&a), "digest": hex(&a), "failure": null},
            {"output": outputs[1].0.display().to_string(), "identity": hex(&a), "digest": hex(&a), "failure": null},
        ])
    );
}
