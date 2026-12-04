//! Shape and feature policy on the bytes produced by LTO and section GC.
use wasmparser::{
    ExternalKind, Operator, Parser, Payload, RefType, ValType, Validator, WasmFeatures,
};

pub fn check_compute(bytes: &[u8], pages: u32) -> Result<(), String> {
    check(bytes, pages, false, false)
}

pub fn check_compute_abi(bytes: &[u8], pages: u32) -> Result<(), String> {
    check(bytes, pages, true, false)
}

/// The installed compiler's synthetic packet law has one extra private staging entry.
pub fn check_compute_packet_fixture_abi(bytes: &[u8], pages: u32) -> Result<(), String> {
    check(bytes, pages, true, true)
}

fn check(bytes: &[u8], pages: u32, framed: bool, packet_fixture: bool) -> Result<(), String> {
    let features = WasmFeatures::WASM1
        | WasmFeatures::SIGN_EXTENSION
        | WasmFeatures::BULK_MEMORY
        | WasmFeatures::SATURATING_FLOAT_TO_INT;
    Validator::new_with_features(features)
        .validate_all(bytes)
        .map_err(|e| e.to_string())?;
    let mut memories = 0;
    let mut exports = Vec::new();
    let mut types = Vec::new();
    let mut functions = Vec::new();
    for item in Parser::new(0).parse_all(bytes) {
        match item.map_err(|e| e.to_string())? {
            Payload::TypeSection(section) if framed => {
                types = section
                    .into_iter_err_on_gc_types()
                    .collect::<Result<_, _>>()
                    .map_err(|e| e.to_string())?;
            }
            Payload::FunctionSection(section) if framed => {
                functions = section
                    .into_iter()
                    .collect::<Result<_, _>>()
                    .map_err(|e| e.to_string())?;
            }
            Payload::ImportSection(section) if section.count() != 0 => {
                return Err("compute module imports a host item".into());
            }
            Payload::StartSection { .. } => return Err("compute module has a start section".into()),
            Payload::CustomSection(section) if !framed || section.name() != "hirsel.compute.v2" => {
                return Err(format!(
                    "unexpected compute custom section {}",
                    section.name()
                ));
            }
            Payload::MemorySection(section) => {
                for memory in section {
                    let m = memory.map_err(|e| e.to_string())?;
                    if m.shared
                        || m.memory64
                        || m.initial != u64::from(pages)
                        || m.maximum != Some(m.initial)
                    {
                        return Err("compute memory differs from its fixed profile".into());
                    }
                    memories += 1;
                }
            }
            Payload::TableSection(tables) => {
                for table in tables {
                    let table = table.map_err(|e| e.to_string())?.ty;
                    if table.element_type != RefType::FUNCREF
                        || table.maximum != Some(table.initial)
                    {
                        return Err("compute requires a closed function table".into());
                    }
                }
            }
            Payload::ExportSection(section) => {
                for export in section {
                    let e = export.map_err(|e| e.to_string())?;
                    exports.push((e.name, e.kind, e.index));
                }
            }
            Payload::CodeSectionEntry(body) => {
                for op in body.get_operators_reader().map_err(|e| e.to_string())? {
                    if matches!(op.map_err(|e| e.to_string())?, Operator::MemoryGrow { .. }) {
                        return Err("compute code grows memory".into());
                    }
                }
            }
            _ => {}
        }
    }
    use ExternalKind::{Func, Global, Memory};
    use ValType::{I32, I64};
    let signatures: &[(&str, ExternalKind, &[ValType])] = if framed {
        &[
            ("hc_begin", Func, &[I32, I32, I64, I64, I64, I64]),
            ("hc_close", Func, &[]),
            ("hc_control", Func, &[]),
            ("hc_detail", Func, &[I32]),
            ("hc_release", Func, &[]),
            ("hc_run", Func, &[]),
            ("memory", Memory, &[]),
        ]
    } else {
        &[
            ("memory", Memory, &[]),
            ("raw_call", Func, &[]),
            ("raw_words", Global, &[]),
        ]
    };
    let fixture_signatures;
    let signatures = if packet_fixture {
        fixture_signatures = {
            let mut signatures = signatures.to_vec();
            signatures.push(("hc_fixture_grants", Func, &[]));
            signatures.sort_by_key(|row| row.0);
            signatures
        };
        &fixture_signatures
    } else {
        signatures
    };
    exports.sort_by_key(|e| e.0);
    if memories != 1 || exports.len() != signatures.len() {
        return Err("unexpected compute exports or memory count".into());
    }
    for ((name, kind, index), &(expected_name, expected_kind, params)) in
        exports.into_iter().zip(signatures)
    {
        if name != expected_name || kind != expected_kind {
            return Err(format!("unexpected compute export {name}"));
        }
        if framed && kind == Func {
            let ty = &types[functions[index as usize] as usize];
            if ty.params() != params || ty.results() != [I32] {
                return Err(format!("unexpected compute export signature {name}"));
            }
        }
    }
    Ok(())
}

/// Read the canonical compute descriptor for SDK generation.
pub fn compute_descriptor(wasm: &[u8]) -> Result<&[u8], String> {
    let mut data = None;
    for item in Parser::new(0).parse_all(wasm) {
        if let Payload::CustomSection(section) = item.map_err(|e| e.to_string())?
            && section.name() == "hirsel.compute.v2"
            && data.replace(section.data()).is_some()
        {
            return Err("duplicate compute descriptor".into());
        }
    }
    data.ok_or_else(|| "missing compute descriptor".into())
}
