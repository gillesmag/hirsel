//! Generate the typed companion from the compute descriptor embedded in the artifact.
use super::{DECLARATIONS, Error, ExportKey, RUNTIME, Schema, StubTypes, check_export_keys};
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
    state: Option<String>,
    entries: Vec<Entry>,
}

#[derive(Deserialize)]
struct Entry {
    id: usize,
    definition: String,
    #[serde(rename = "path", deserialize_with = "read_key")]
    key: ExportKey,
    role: String,
    parameters: Vec<Schema>,
    #[serde(rename = "parameterNames")]
    parameter_names: Vec<String>,
    result: Schema,
}

fn read_key<'de, D: serde::Deserializer<'de>>(source: D) -> Result<ExportKey, D::Error> {
    ExportKey::from_components(Vec::deserialize(source)?).map_err(serde::de::Error::custom)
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

pub fn files(
    section: &[u8],
    artifact_hash: &str,
    package_name: Option<&str>,
) -> Result<BTreeMap<&'static str, String>, Error> {
    let Section { sha256, descriptor } = serde_json::from_slice(section)?;
    check_export_keys(
        descriptor
            .entries
            .iter()
            .map(|e| (&e.key, e.definition.as_bytes())),
    )?;
    let mut js = shipped(include_str!("sdk_compute.js"));
    js.push_str(&shipped(include_str!("sdk_namespace.js")));
    writeln!(
        js,
        "const artifactHash = {}, descriptorHash = {};",
        serde_json::to_string(artifact_hash)?,
        serde_json::to_string(&sha256)?
    )?;
    let mut ts = include_str!("sdk_compute.d.ts").to_owned();
    // Typed and encoded members by role: call, step, view.
    let mut typed = [(); 3].map(|()| StubTypes::default());
    let mut raw = [(); 3].map(|()| StubTypes::default());
    let mut opens = StubTypes::default();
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
        let params = params.join(", ");
        let (at, held) = match e.role.as_str() {
            "call" => (0, ""),
            "step" => (1, " | HeldRefusal"),
            "view" => (2, " | HeldRefusal"),
            "open" => {
                opens.insert(&e.key, format!("({params}) => Outcome<Opened<{name}>>"));
                continue;
            }
            other => return Err(format!("unknown compute role {other}").into()),
        };
        typed[at].insert(&e.key, format!("Entry<[{params}], Outcome<{name}>{held}>"));
        raw[at].insert(
            &e.key,
            format!(
                "(dest: Uint8Array, encodedTuple: Uint8Array, limits: Limits) => IntoOutcome{held}"
            ),
        );
    }
    let [calls, steps, views] = typed.map(|members| members.render());
    let [raw_calls, raw_steps, raw_views] = raw.map(|members| members.render());
    if descriptor.state.is_some() {
        // An open's frame holds `()` where its signature has the state type.
        writeln!(
            ts,
            "export interface Machine {{ readonly step: {steps}; readonly view: {views}; \
             readonly rawInto: {{ readonly step: {raw_steps}; readonly view: {raw_views} }}; \
             readonly held: bigint; readonly retired: boolean; close(): void }}\n\
             export type Opened<R> = R extends undefined ? Machine : \
             R extends {{tag:'Ok'}} ? {{tag:'Ok'; value:Machine}} : R;\n\
             export interface Binding {{ readonly call: {calls}; readonly rawInto: {raw_calls}; \
             readonly open: {} }}",
            opens.render()
        )?;
    } else {
        writeln!(
            ts,
            "export interface Binding {{ readonly call: {calls}; readonly rawInto: {raw_calls} }}"
        )?;
    }
    let mut files = BTreeMap::from([
        ("index.js", js),
        ("codec.js", shipped(RUNTIME)),
        ("codec.d.ts", DECLARATIONS.to_owned()),
        ("index.d.ts", ts),
    ]);
    if let Some(name) = package_name {
        let package = serde_json::json!({"name": name, "type": "module",
            "exports": {"types": "./index.d.ts", "default": "./index.js"}});
        files.insert("package.json", format!("{package}\n"));
    }
    let names = files.keys().copied().chain(std::iter::once("compute.wasm"));
    let inventory = crate::browser::module_manifest(names)?;
    files.insert("modules.json", inventory);
    Ok(files)
}

// Comments and indentation document a loader template; the shipped loader
// leaves them out. The templates hold no multi-line string or template literal.
fn shipped(template: &str) -> String {
    template
        .lines()
        .map(str::trim)
        .filter(|line| !line.starts_with("//") || line.starts_with("// @"))
        .flat_map(|line| [line, "\n"])
        .collect()
}
