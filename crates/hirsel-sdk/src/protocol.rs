//! TypeScript rendering of the language-independent client contract.
use super::contract::{self, ClientSchema, nominal, short_name};
use super::{Error, Schema};
use serde_json::json;
use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write;

pub(super) fn emit(bytes: &[u8], files: &mut BTreeMap<String, String>) -> Result<(), Error> {
    let contract = ClientSchema::from_frame(bytes)?;
    let frame = &contract.frame;
    let defs = frame.definitions();
    let mut names = BTreeSet::new();
    for d in contract.step.definitions() {
        let name = short_name(d);
        if !name.starts_with(|c: char| c.is_ascii_uppercase())
            || !name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
            || !names.insert(name)
        {
            return Err(format!("Malformed: ambiguous or invalid protocol type {name}").into());
        }
    }

    let mut js = format!("export const frameDefinitions = {};\n", json!(defs));
    let mut ts = String::new();
    let mut exports = Vec::new();
    for (i, d) in defs.iter().enumerate() {
        let name = short_name(d);
        exports.push(name);
        writeln!(
            js,
            "export const {name} = makeCodec([19,{i}], frameDefinitions);"
        )?;
        let ty = Schema::definition_type(d, &|i| short_name(&defs[i]).into());
        writeln!(
            ts,
            "export type {name} = {ty};\nexport const {name}: Codec<{name}>;"
        )?;
        // Existing public declaration names refer to the reflected nominal types.
        writeln!(ts, "export type FrameDef{i} = {name};")?;
    }
    files.get_mut("codec.js").unwrap().push_str(&js);
    files.get_mut("codec.d.ts").unwrap().push_str(&ts);
    let exports = exports.join(",");
    let mut js = format!(
        "export {{{exports}}} from './codec.js';\nexport const subprotocol = 'hirsel.7';\n"
    );
    let mut ts =
        format!("export {{{exports}}} from './codec.js';\nexport const subprotocol: 'hirsel.7';\n");
    for (name, codes) in [
        ("Raised", contract::RAISED),
        ("BadKind", contract::BAD_KIND),
    ] {
        let table = codes
            .iter()
            .map(|(key, value)| format!("{key}:{value}"))
            .collect::<Vec<_>>()
            .join(",");
        writeln!(js, "export const {name} = Object.freeze({{{table}}});")?;
        writeln!(ts, "export const {name}: Readonly<{{{table}}}>;")?;
    }
    files.insert("frame.js".into(), js);
    files.insert("frame.d.ts".into(), ts);

    let all = contract.step.definitions();
    let added = &all[defs.len()..];
    let mut js = format!(
        "import {{makeCodec,frameDefinitions}} from './codec.js';\nconst definitions = frameDefinitions.concat({});\n",
        json!(added)
    );
    let mut ts = "import type {Codec, Option} from './codec.js';\nimport type * as wire from './frame.js';\n".to_owned();
    for (offset, d) in added.iter().enumerate() {
        let i = defs.len() + offset;
        let name = short_name(d);
        let ty = Schema::definition_type(d, &|i| {
            let name = short_name(&all[i]);
            if i < defs.len() {
                format!("wire.{name}")
            } else {
                name.into()
            }
        });
        writeln!(
            js,
            "export const {name} = makeCodec([19,{i}], definitions);"
        )?;
        writeln!(
            ts,
            "export type {name} = {ty};\nexport const {name}: Codec<{name}>;"
        )?;
    }
    let digest = contract::CLIENT_CONTRACT_DIGEST.map(|bytes| hirsel_core_ids::hex::encode(&bytes));
    writeln!(js, "export const clientContractDigest = {};", json!(digest))?;
    ts.push_str("export const clientContractDigest: string | null;\n");
    files.insert("step.js".into(), js);
    files.insert("step.d.ts".into(), ts);
    files.insert(
        "step-schema.json".into(),
        format!("{}\n", json!(contract.step)),
    );
    files.insert(
        "package.json".into(),
        format!(
            "{}\n",
            json!({"type":"module","clientContractDigest":digest})
        ),
    );
    Ok(())
}

pub(super) fn emit_http_outcome(
    schema: &ClientSchema,
    files: &mut BTreeMap<String, String>,
) -> Result<(), Error> {
    if let Some(http) = files.get_mut("http.js") {
        let definitions = schema.frame.definitions();
        let index = nominal(definitions, "Outcome")?;
        writeln!(
            http,
            "const outcomeSchema = {};",
            json!([[19, index], definitions])
        )?;
    }
    Ok(())
}
