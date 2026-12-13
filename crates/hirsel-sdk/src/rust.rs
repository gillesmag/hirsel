//! Source-only Rust packages from Describe and the reflected Runner contract.
use crate::binding::BindingIr;
use crate::contract::{
    CLIENT_CONTRACT_DIGEST, ClientSchema, ROW_KEY_TABLE_ID, SUBPROTOCOL, nominal_name, short_name,
};
use crate::{Disclosure, Error, Recovery, Retention, SlotKind};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::fmt::Write;
use std::path::Path;

#[cfg(test)]
mod tests;

/// The kernel crate's sources. `protocol.rs` is generated beside them.
const KERNEL: &[(&str, &str)] = &[
    ("src/lib.rs", include_str!("../../hirsel-client/src/lib.rs")),
    (
        "src/codec.rs",
        include_str!("../../hirsel-client/src/codec.rs"),
    ),
    (
        "src/bindings.rs",
        include_str!("../../hirsel-client/src/bindings.rs"),
    ),
    (
        "src/kernel.rs",
        include_str!("../../hirsel-client/src/kernel.rs"),
    ),
    (
        "src/traffic.rs",
        include_str!("../../hirsel-client/src/traffic.rs"),
    ),
    (
        "src/queues.rs",
        include_str!("../../hirsel-client/src/queues.rs"),
    ),
    (
        "src/lanes.rs",
        include_str!("../../hirsel-client/src/lanes.rs"),
    ),
    (
        "src/playout.rs",
        include_str!("../../hirsel-client/src/playout.rs"),
    ),
    (
        "src/frame.rs",
        include_str!("../../hirsel-client/src/frame.rs"),
    ),
    (
        "src/live.rs",
        include_str!("../../hirsel-client/src/live.rs"),
    ),
    // The recorder is its own crate, so a plain build never compiles it.
    (
        "tap/src/lib.rs",
        include_str!("../../hirsel-client-tap/src/lib.rs"),
    ),
];

const VERSION: &str = env!("CARGO_PKG_VERSION");

/// The protocol module of the kernel crate, as committed in `crates/hirsel-client`.
pub(crate) fn protocol(frame: &[u8]) -> Result<String, Error> {
    let schema = ClientSchema::from_frame(frame)?;
    let definitions = schema.step.definitions();
    let mut emitter = Emitter::new(
        definitions,
        definitions
            .iter()
            .map(|d| short_name(d).to_owned())
            .collect(),
        "crate",
        "Protocol",
    );
    let mut rust = String::from(
        "//! The client contract's types. `hirsel sdk rust-protocol` writes this file.\n\n",
    );
    match CLIENT_CONTRACT_DIGEST.map(|digest| hirsel_core_ids::hex::encode(&digest)) {
        Some(digest) => writeln!(
            rust,
            "pub const CLIENT_CONTRACT_DIGEST: Option<&str> =\n    Some(\"{digest}\");"
        )?,
        None => writeln!(
            rust,
            "pub const CLIENT_CONTRACT_DIGEST: Option<&str> = None;"
        )?,
    }
    writeln!(rust, "pub const SUBPROTOCOL: &str = \"{SUBPROTOCOL}\";")?;
    let table = emitter.ty(&json!([ROW_KEY_TABLE_ID]), None)?;
    emitter.alias("RowKeyTable", &table);
    emitter.definitions()?;
    rust.push_str(&emitter.finish());
    Ok(rust)
}

pub(crate) fn write(ir: &BindingIr<'_>, frame: &[u8], out: &Path) -> Result<(), Error> {
    let name = out.file_name().and_then(|name| name.to_str()).unwrap_or("");
    if !name.starts_with(|c: char| c.is_ascii_alphabetic())
        || !name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
        || name.starts_with("hirsel")
    {
        return Err("expected a Rust Place package directory with a distinct crate name".into());
    }
    let parent = out
        .parent()
        .filter(|path| !path.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    let place = render_place(ir)?;
    let kernel = write_kernel(frame, parent)?;
    let manifest = format!(
        "[package]\nname = \"{name}\"\nversion = \"{VERSION}\"\nedition = \"2024\"\n\n[dependencies]\nhirsel-client = {{ path = \"../{kernel}\" }}\n"
    );
    let files = BTreeMap::from([("Cargo.toml", manifest), ("src/lib.rs", place)]);
    crate::publish::place(out, &files, &[])
}

fn write_kernel(frame: &[u8], parent: &Path) -> Result<String, Error> {
    let protocol = protocol(frame)?;
    let manifest = format!(
        "[package]\nname = \"hirsel-client\"\nversion = \"{VERSION}\"\nedition = \"2024\"\n\n[dependencies]\n\n[lints.rust]\nunexpected_cfgs = {{ level = \"warn\", check-cfg = [\"cfg(hirsel_tap)\"] }}\n"
    );
    let tap = format!(
        "[package]\nname = \"hirsel-client-tap\"\nversion = \"{VERSION}\"\nedition = \"2024\"\n\n[dependencies]\nhirsel-client = {{ path = \"..\" }}\n\n[lints.rust]\nunexpected_cfgs = {{ level = \"warn\", check-cfg = [\"cfg(hirsel_tap)\"] }}\n"
    );
    let mut files: BTreeMap<&str, &str> = KERNEL.iter().copied().collect();
    files.insert("Cargo.toml", &manifest);
    files.insert("src/protocol.rs", &protocol);
    files.insert("tap/Cargo.toml", &tap);
    let mut hash = Sha256::new();
    for (name, contents) in &files {
        hash.update(name.as_bytes());
        hash.update([0]);
        hash.update(Sha256::digest(contents.as_bytes()));
    }
    let kernel = format!(
        "hirsel-client-{}",
        hirsel_core_ids::hex::encode(&hash.finalize())
    );
    crate::publish::kernel(parent, &parent.join(&kernel), &files)?;
    Ok(kernel)
}

fn render_place(ir: &BindingIr<'_>) -> Result<String, Error> {
    let manifest = crate::manifest::value(ir);
    let entries = array(&manifest["entries"])?;
    let mut rust = String::from(
        "//! A Place's entries and their types. `hirsel sdk rust-remote` writes this file.\n#![allow(non_upper_case_globals, non_snake_case)]\n\n",
    );
    let mut validations = String::new();
    let mut tree = Module::default();
    for (i, (entry, binding_entry)) in entries.iter().zip(&ir.entries).enumerate() {
        let prefix = format!("Entry{i}");
        let mut codec = |schema: &Value, part: &str| -> Result<String, Error> {
            let name = format!("{prefix}{part}");
            let mode = if schema["key"].as_bool().ok_or("missing codec key mode")? {
                "key"
            } else {
                "value"
            };
            let definitions = array(&schema["definitions"])?;
            let names = definitions
                .iter()
                .enumerate()
                .map(|(index, def)| {
                    let nominal = nominal_name(def["name"].as_str().unwrap_or(""));
                    format!("{name}Definition{index}_{}", type_name(nominal))
                })
                .collect();
            let mut emitter = Emitter::new(definitions, names, "hirsel_client", &name);
            let root = emitter.ty(&schema["root"], None)?;
            emitter.alias(&name, &root);
            emitter.definitions()?;
            rust.push_str(&emitter.finish());
            let constant = format!("ENTRY{i}_{}", part.to_ascii_uppercase());
            writeln!(
                rust,
                "pub const {constant}: hirsel_client::codec::Codec<{name}> = hirsel_client::codec::Codec::{mode}();\n"
            )?;
            Ok(constant)
        };
        let arguments = codec(&entry["args"], "Args")?;
        let result = codec(&entry["result"], "Result")?;
        let mut slots = String::new();
        let mut descriptors = String::new();
        let mut typed_slots = String::new();
        for (s, (slot, declared)) in array(&entry["slots"])?
            .iter()
            .zip(binding_entry.binding.slots())
            .enumerate()
        {
            let key = codec(&slot["key"], &format!("Slot{s}Key"))?;
            let value = codec(&slot["value"], &format!("Slot{s}Row"))?;
            write!(
                slots,
                "hirsel_client::bindings::SlotValidation {{ key: |bytes| {key}.check(bytes), value: |bytes| {value}.check(bytes) }}, "
            )?;
            write!(
                descriptors,
                "hirsel_client::bindings::SlotDescriptor {{ name: {:?}, kind: hirsel_client::bindings::SlotKind::{}, disclosure: hirsel_client::bindings::Disclosure::{} }}, ",
                declared.name,
                slot_kind(declared.kind),
                disclosure(declared.disclosure)
            )?;
            writeln!(
                typed_slots,
                "pub const ENTRY{i}_SLOT{s}: hirsel_client::bindings::Slot<{prefix}Slot{s}Key, {prefix}Slot{s}Row, hirsel_client::bindings::access::{}> = hirsel_client::bindings::Slot::new({s}, {:?});\n",
                declared.access().name(),
                declared.name
            )?;
        }
        let kind = text(&entry["kind"])?;
        let retention = match binding_entry.binding.retention() {
            None => String::new(),
            Some(Retention::Volatile) => "Volatile".to_owned(),
            Some(Retention::Cached) => "Cached".to_owned(),
            Some(Retention::Pinnable { max_bytes }) => {
                format!("Pinnable {{ max_bytes: {max_bytes} }}")
            }
        };
        let query = format!(
            "hirsel_client::bindings::QueryBinding::new({i}, crate::{arguments}, crate::{result}, &[{descriptors}], hirsel_client::bindings::Retention::{retention})"
        );
        let (role, binding, ty) = match kind {
            "query" => (
                "Query".to_owned(),
                query,
                format!(
                    "hirsel_client::bindings::QueryBinding<crate::{prefix}Args, crate::{prefix}Result>"
                ),
            ),
            "event" => {
                let payload = codec(&entry["event"]["payload"], "Payload")?;
                let binding = format!(
                    "hirsel_client::bindings::EventBinding::new({query}, crate::{payload})"
                );
                (
                    format!("Event(|bytes| {payload}.check(bytes))"),
                    binding,
                    format!(
                        "hirsel_client::bindings::EventBinding<crate::{prefix}Args, crate::{prefix}Result, crate::{prefix}Payload>"
                    ),
                )
            }
            "room" => {
                let room_state = codec(&entry["room"]["state"], "State")?;
                let room_message = codec(&entry["room"]["message"], "Message")?;
                let binding = format!(
                    "hirsel_client::bindings::RoomBinding::new({query}, crate::{room_state}, crate::{room_message})"
                );
                (
                    format!(
                        "Room {{ state: |bytes| {room_state}.check(bytes), message: |bytes| {room_message}.check(bytes) }}"
                    ),
                    binding,
                    format!(
                        "hirsel_client::bindings::RoomBinding<crate::{prefix}Args, crate::{prefix}Result, crate::{prefix}State, crate::{prefix}Message>"
                    ),
                )
            }
            "granted" | "transact" | "compute" => (
                if kind == "granted" { "Granted" } else { "Call" }.to_owned(),
                format!(
                    "hirsel_client::bindings::CallBinding::new({i}, crate::{arguments}, crate::{result})"
                ),
                format!(
                    "hirsel_client::bindings::CallBinding<crate::{prefix}Args, crate::{prefix}Result>"
                ),
            ),
            other => return Err(format!("unknown Place entry kind {other}").into()),
        };
        rust.push_str(&typed_slots);
        let recovery = match serde_json::from_value::<Option<Recovery>>(entry["recovery"].clone())?
        {
            Some(recovery) => format!(
                "Some(hirsel_client::protocol::Recovery::{})",
                recovery.wire_name()
            ),
            None => "None".into(),
        };
        writeln!(
            validations,
            "            hirsel_client::bindings::EntryValidation {{\n                want: hirsel_client::protocol::Want {{ identity: vec!{:?}, args_fp: {}, result_fp: {}, recovery: {recovery} }},\n                arguments: |bytes| {arguments}.check(bytes),\n                result: |bytes| {result}.check(bytes),\n                slots: vec![{slots}],\n                role: hirsel_client::bindings::EntryRole::{role},\n            }},",
            serde_json::from_value::<Vec<u8>>(entry["identity"].clone())?,
            text(&entry["args_fp"])?.parse::<u64>()?,
            text(&entry["result_fp"])?.parse::<u64>()?,
        )?;
        let mut module = &mut tree;
        for part in &binding_entry.key.module {
            module = module.children.entry(part).or_default();
        }
        module.entries.push((&binding_entry.key.name, ty, binding));
    }
    writeln!(
        rust,
        "pub fn configuration() -> hirsel_client::bindings::PlaceConfiguration {{\n    hirsel_client::bindings::PlaceConfiguration {{\n        digest: vec!{:?},\n        target: {:?}.to_owned(),\n        allowance: {},\n        entries: vec![\n{validations}        ],\n    }}\n}}\n",
        ir.digest, ir.target, ir.n_place
    )?;
    tree.emit(&mut rust, "place", "")?;
    Ok(rust)
}

#[derive(Default)]
struct Module<'a> {
    children: BTreeMap<&'a str, Module<'a>>,
    entries: Vec<(&'a str, String, String)>,
}

impl Module<'_> {
    fn emit(&self, rust: &mut String, name: &str, indent: &str) -> std::fmt::Result {
        writeln!(rust, "{indent}pub mod {name} {{")?;
        let inner = format!("{indent}    ");
        writeln!(rust, "{inner}pub mod modules {{")?;
        let member = format!("{inner}    ");
        for (part, child) in &self.children {
            child.emit(rust, &export_identifier(part), &member)?;
        }
        writeln!(rust, "{inner}}}\n{inner}pub mod entries {{")?;
        for (name, ty, binding) in &self.entries {
            writeln!(
                rust,
                "{member}pub const {}: {ty} = {binding};",
                export_identifier(name)
            )?;
        }
        writeln!(rust, "{inner}}}\n{indent}}}")
    }
}

struct Emitter<'a> {
    definitions: &'a [Value],
    names: Vec<String>,
    /// For each definition, the definitions it holds inline, directly or through others.
    inline: Vec<Vec<bool>>,
    kernel: &'a str,
    scope: &'a str,
    tuples: BTreeMap<String, String>,
    out: String,
}

impl<'a> Emitter<'a> {
    fn new(definitions: &'a [Value], names: Vec<String>, kernel: &'a str, scope: &'a str) -> Self {
        let count = definitions.len();
        let mut inline = vec![vec![false; count]; count];
        for (from, definition) in definitions.iter().enumerate() {
            let mut held = Vec::new();
            match definition["kind"].as_u64() {
                Some(0) => {
                    for field in definition["body"].as_array().into_iter().flatten() {
                        held_inline(&field["type"], &mut held);
                    }
                }
                Some(1) => {
                    for variant in definition["body"].as_array().into_iter().flatten() {
                        for field in variant["fields"].as_array().into_iter().flatten() {
                            held_inline(field, &mut held);
                        }
                    }
                }
                _ => held_inline(&definition["body"], &mut held),
            }
            for to in held {
                if to < count {
                    inline[from][to] = true;
                }
            }
        }
        for via in 0..count {
            for from in 0..count {
                if inline[from][via] {
                    let reached = inline[via].clone();
                    for (to, reached) in reached.into_iter().enumerate() {
                        if reached {
                            inline[from][to] = true;
                        }
                    }
                }
            }
        }
        Self {
            definitions,
            names,
            inline,
            kernel,
            scope,
            tuples: BTreeMap::new(),
            out: String::new(),
        }
    }

    /// The Rust type of `expr`. `owner` is the definition that holds it, if one does.
    fn ty(&mut self, expr: &Value, owner: Option<usize>) -> Result<String, Error> {
        let kernel = self.kernel;
        let atom = match expr[0].as_u64() {
            Some(0) => "()",
            Some(1) => "bool",
            Some(2) => "char",
            Some(3) => "u8",
            Some(4) => "u16",
            Some(5) => "u32",
            Some(6) => "u64",
            Some(7) => "i8",
            Some(8) => "i16",
            Some(9) => "i32",
            Some(10) => "i64",
            Some(11) => "f32",
            Some(12) => "f64",
            Some(13) => "String",
            // A list holds its elements behind a pointer, so they need no box.
            Some(14) => return Ok(format!("Vec<{}>", self.ty(&expr[1], None)?)),
            Some(15) => {
                return Ok(format!(
                    "{kernel}::codec::Map<{}, {}>",
                    self.ty(&expr[1], None)?,
                    self.ty(&expr[2], None)?
                ));
            }
            Some(16) => return Ok(format!("Option<{}>", self.ty(&expr[1], owner)?)),
            Some(17) => {
                return Ok(format!(
                    "Result<{}, {}>",
                    self.ty(&expr[1], owner)?,
                    self.ty(&expr[2], owner)?
                ));
            }
            Some(18) => {
                let fields = array(&expr[1])?
                    .iter()
                    .map(|field| self.ty(field, owner))
                    .collect::<Result<Vec<_>, Error>>()?;
                // The kernel encodes tuples up to twelve fields; a wider one gets a record.
                if fields.len() <= 12 {
                    return Ok(match fields.len() {
                        0 => "()".into(),
                        _ => format!("({},)", fields.join(", ")),
                    });
                }
                let identity = fields.join(", ");
                if let Some(name) = self.tuples.get(&identity) {
                    return Ok(name.clone());
                }
                let name = format!("{}Tuple{}", self.scope, self.tuples.len());
                let fields: Vec<_> = fields
                    .into_iter()
                    .enumerate()
                    .map(|(index, ty)| (format!("item{index}"), ty))
                    .collect();
                self.record(&name, &fields);
                self.tuples.insert(identity, name.clone());
                return Ok(name);
            }
            Some(19) => {
                let target = usize::try_from(expr[1].as_u64().ok_or("invalid codec reference")?)?;
                let name = self.names.get(target).ok_or("invalid codec definition")?;
                // A type that holds itself inline has no finite size.
                let recursive =
                    owner.is_some_and(|owner| owner == target || self.inline[target][owner]);
                return Ok(if recursive {
                    format!("Box<{name}>")
                } else {
                    name.clone()
                });
            }
            Some(20) => "std::convert::Infallible",
            Some(21) => {
                return Ok(format!(
                    "{kernel}::codec::Descending<{}>",
                    self.ty(&expr[1], owner)?
                ));
            }
            _ => return Err("invalid codec opcode".into()),
        };
        Ok(atom.into())
    }

    fn definitions(&mut self) -> Result<(), Error> {
        for (index, def) in self.definitions.iter().enumerate() {
            let name = self.names[index].clone();
            match def["kind"].as_u64() {
                Some(0) => {
                    let fields = array(&def["body"])?
                        .iter()
                        .filter(|field| field["removed"] != true)
                        .map(|field| {
                            Ok((
                                identifier(text(&field["name"])?),
                                self.ty(&field["type"], Some(index))?,
                            ))
                        })
                        .collect::<Result<Vec<_>, Error>>()?;
                    self.record(&name, &fields);
                }
                Some(1) => {
                    let mut variants = String::new();
                    for (tag, variant) in array(&def["body"])?.iter().enumerate() {
                        if variant["removed"] == true {
                            continue;
                        }
                        let fields = array(&variant["fields"])?
                            .iter()
                            .enumerate()
                            .map(|(at, field)| {
                                Ok(format!("f{at}: {}", self.ty(field, Some(index))?))
                            })
                            .collect::<Result<Vec<_>, Error>>()?;
                        let case = identifier(&type_name(text(&variant["name"])?));
                        if fields.is_empty() {
                            writeln!(variants, "        {tag} => {case},")?;
                        } else {
                            writeln!(variants, "        {tag} => {case}({}),", fields.join(", "))?;
                        }
                    }
                    if variants.is_empty() {
                        self.alias(&name, "std::convert::Infallible");
                    } else {
                        let kernel = self.kernel;
                        write!(
                            self.out,
                            "\n{kernel}::wire! {{\n    enum {name} {{\n{variants}    }}\n}}\n"
                        )?;
                    }
                }
                Some(2) => {
                    let ty = self.ty(&def["body"], Some(index))?;
                    self.alias(&name, &ty);
                }
                _ => return Err("invalid codec definition kind".into()),
            }
        }
        Ok(())
    }

    fn record(&mut self, name: &str, fields: &[(String, String)]) {
        let kernel = self.kernel;
        write!(self.out, "\n{kernel}::wire! {{\n    struct {name} {{\n").unwrap();
        for (field, ty) in fields {
            writeln!(self.out, "        {field}: {ty},").unwrap();
        }
        self.out.push_str("    }\n}\n");
    }

    fn alias(&mut self, name: &str, ty: &str) {
        let kernel = self.kernel;
        write!(
            self.out,
            "\n{kernel}::wire! {{\n    type {name} = {ty};\n}}\n"
        )
        .unwrap();
    }

    fn finish(self) -> String {
        self.out
    }
}

/// The definitions `expr` holds without a pointer between.
fn held_inline(expr: &Value, held: &mut Vec<usize>) {
    match expr[0].as_u64() {
        Some(16 | 21) => held_inline(&expr[1], held),
        Some(17) => {
            held_inline(&expr[1], held);
            held_inline(&expr[2], held);
        }
        Some(18) => {
            for field in expr[1].as_array().into_iter().flatten() {
                held_inline(field, held);
            }
        }
        Some(19) => held.extend(
            expr[1]
                .as_u64()
                .and_then(|index| usize::try_from(index).ok()),
        ),
        _ => {}
    }
}

fn slot_kind(kind: SlotKind) -> &'static str {
    match kind {
        SlotKind::Table => "Table",
        SlotKind::Cell => "Cell",
        SlotKind::Log => "Log",
        SlotKind::Groups => "Groups",
        SlotKind::SeqTable => "SeqTable",
    }
}

fn disclosure(disclosure: Disclosure) -> &'static str {
    match disclosure {
        Disclosure::Opaque => "Opaque",
        Disclosure::Disclosed => "Disclosed",
    }
}

fn type_name(value: &str) -> String {
    let mut name = String::new();
    for c in value.chars() {
        if c.is_ascii_alphanumeric() || c == '_' {
            name.push(c);
        } else {
            write!(name, "_u{:x}_", u32::from(c)).unwrap();
        }
    }
    if !name.starts_with(|c: char| c.is_ascii_alphabetic()) {
        name.insert(0, 'T');
    }
    name
}

fn export_identifier(source: &str) -> String {
    let verbatim = !matches!(source, "" | "_" | "self" | "Self" | "super" | "crate")
        && !source.as_bytes()[0].is_ascii_digit()
        && source
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || c == b'_');
    identifier(&crate::stubs::export_ident(source, verbatim))
}

fn identifier(value: &str) -> String {
    const KEYWORDS: &[&str] = &[
        "abstract", "as", "async", "await", "become", "box", "break", "const", "continue", "do",
        "dyn", "else", "enum", "extern", "false", "final", "fn", "for", "gen", "if", "impl", "in",
        "let", "loop", "macro", "match", "mod", "move", "mut", "override", "priv", "pub", "ref",
        "return", "static", "struct", "trait", "true", "try", "type", "typeof", "unsafe",
        "unsized", "use", "virtual", "where", "while", "yield",
    ];
    let mut name = String::new();
    for (index, c) in value.char_indices() {
        if c.is_ascii_alphabetic() || c == '_' || (index != 0 && c.is_ascii_digit()) {
            name.push(c);
        } else {
            write!(name, "_u{:x}_", u32::from(c)).unwrap();
        }
    }
    // These four cannot be raw identifiers.
    if matches!(
        name.as_str(),
        "" | "_" | "self" | "Self" | "super" | "crate"
    ) {
        name.push_str("_hirsel");
    }
    if KEYWORDS.contains(&name.as_str()) {
        name.insert_str(0, "r#");
    }
    name
}

fn array(value: &Value) -> Result<&[Value], Error> {
    value
        .as_array()
        .map(Vec::as_slice)
        .ok_or_else(|| "expected codec array".into())
}

fn text(value: &Value) -> Result<&str, Error> {
    value.as_str().ok_or_else(|| "expected codec name".into())
}
