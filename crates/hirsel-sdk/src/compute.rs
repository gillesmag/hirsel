//! Generate the typed companion from the compute descriptor embedded in the artifact.
use super::{Error, RUNTIME, Schema, StubTypes, path_collision};
use serde::Deserialize;
use std::collections::BTreeMap;
use std::fmt::Write;

#[derive(Deserialize)]
struct Section {
    sha256: String,
    descriptor: Descriptor,
}

#[derive(Deserialize)]
struct Descriptor {
    entries: Vec<Entry>,
}

#[derive(Deserialize)]
struct Entry {
    id: usize,
    path: Vec<String>,
    parameters: Vec<Schema>,
    result: Schema,
}

pub fn files(section: &[u8], artifact_hash: &str) -> Result<BTreeMap<&'static str, String>, Error> {
    let Section { sha256, descriptor } = serde_json::from_slice(section)?;
    let paths = descriptor
        .entries
        .iter()
        .map(|e| e.path.clone())
        .collect::<Vec<_>>();
    if path_collision(&paths).is_some() {
        return Err("colliding compute stub paths".into());
    }
    let mut js = include_str!("sdk_compute.js").to_owned();
    writeln!(
        js,
        "const artifactHash = {}, descriptorHash = {};",
        serde_json::to_string(artifact_hash)?,
        serde_json::to_string(&sha256)?
    )?;
    let mut ts = include_str!("sdk_compute.d.ts").to_owned();
    let mut calls = StubTypes::default();
    let mut raw = StubTypes::default();
    for e in descriptor.entries {
        let mut params = Vec::new();
        for (i, schema) in e.parameters.iter().enumerate() {
            let name = format!("Arg{}_{i}", e.id);
            ts.push_str(&schema.type_declarations(&name));
            params.push(format!("arg{i}: {name}"));
        }
        let name = format!("Value{}", e.id);
        ts.push_str(&e.result.type_declarations(&name));
        params.push("limits: Limits".into());
        calls.insert(
            &e.path,
            format!("({}) => Outcome<{name}>", params.join(", ")),
        );
        raw.insert(
            &e.path,
            "(encodedTuple: Uint8Array, limits: Limits) => Outcome<Uint8Array>".into(),
        );
    }
    writeln!(
        ts,
        "export interface Binding {{ readonly call: {}; readonly raw: {} }}",
        calls.render(),
        raw.render()
    )?;
    Ok(BTreeMap::from([
        ("package.json", "{\"type\":\"module\",\"exports\":{\"types\":\"./index.d.ts\",\"default\":\"./index.js\"}}\n".into()),
        ("index.js", js), ("codec.js", RUNTIME.to_owned()), ("index.d.ts", ts),
    ]))
}
