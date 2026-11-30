//! Generate the typed companion from the compute descriptor embedded in the artifact.
use super::{DECLARATIONS, Error, RUNTIME, Schema, StubTypes, path_collision};
use serde::Deserialize;
use std::collections::{BTreeMap, BTreeSet};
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
    #[serde(rename = "parameterNames")]
    parameter_names: Vec<String>,
    result: Schema,
}

fn parameter_label(source: &str, position: usize, used: &mut BTreeSet<String>) -> String {
    let mut chars = source.bytes();
    let identifier = chars
        .next()
        .is_some_and(|c| c.is_ascii_alphabetic() || c == b'_')
        && chars.all(|c| c.is_ascii_alphanumeric() || c == b'_');
    let strict_keywords = [
        "arguments",
        "await",
        "break",
        "case",
        "catch",
        "class",
        "const",
        "continue",
        "debugger",
        "default",
        "delete",
        "do",
        "else",
        "enum",
        "eval",
        "export",
        "extends",
        "false",
        "finally",
        "for",
        "function",
        "if",
        "implements",
        "import",
        "in",
        "instanceof",
        "interface",
        "let",
        "new",
        "null",
        "package",
        "private",
        "protected",
        "public",
        "return",
        "static",
        "super",
        "switch",
        "this",
        "throw",
        "true",
        "try",
        "typeof",
        "var",
        "void",
        "while",
        "with",
        "yield",
    ];
    if identifier && source != "_" {
        let label = if source == "limits" || strict_keywords.contains(&source) {
            format!("${source}")
        } else {
            source.to_owned()
        };
        if used.insert(label.clone()) {
            return label;
        }
    }
    // Source identifiers never contain `$`, so positional labels have their own namespace.
    format!("$arg{position}")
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
    let mut raw_into = StubTypes::default();
    for e in descriptor.entries {
        let mut params = Vec::new();
        let mut used = BTreeSet::new();
        for (i, schema) in e.parameters.iter().enumerate() {
            let name = format!("Arg{}_{i}", e.id);
            ts.push_str(&schema.type_declarations(&name));
            let label = e.parameter_names.get(i).map_or("", String::as_str);
            let label = parameter_label(label, i, &mut used);
            params.push(format!("{label}: {name}"));
        }
        let name = format!("Value{}", e.id);
        ts.push_str(&e.result.type_declarations(&name));
        params.push("limits: Limits".into());
        calls.insert(
            &e.path,
            format!("({}) => Outcome<{name}>", params.join(", ")),
        );
        raw_into.insert(
            &e.path,
            "(dest: Uint8Array, encodedTuple: Uint8Array, limits: Limits) => IntoOutcome".into(),
        );
    }
    writeln!(
        ts,
        "export interface Binding {{ readonly call: {}; readonly rawInto: {} }}",
        calls.render(),
        raw_into.render()
    )?;
    let mut files = BTreeMap::from([
        ("package.json", "{\"type\":\"module\",\"exports\":{\"types\":\"./index.d.ts\",\"default\":\"./index.js\"}}\n".into()),
        ("index.js", js), ("codec.js", RUNTIME.to_owned()), ("codec.d.ts", DECLARATIONS.to_owned()), ("index.d.ts", ts),
    ]);
    let names = files.keys().copied().chain(std::iter::once("compute.wasm"));
    let inventory = crate::browser::module_manifest(names)?;
    files.insert("modules.json", inventory);
    Ok(files)
}
