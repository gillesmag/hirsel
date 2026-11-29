//! Shape and feature policy on the bytes produced by LTO and section GC.
use wasmparser::{ExternalKind, Operator, Parser, Payload, RefType, Validator, WasmFeatures};

pub fn check_compute(bytes: &[u8], pages: u32) -> Result<(), String> {
    let features = WasmFeatures::WASM1
        | WasmFeatures::SIGN_EXTENSION
        | WasmFeatures::BULK_MEMORY
        | WasmFeatures::SATURATING_FLOAT_TO_INT;
    Validator::new_with_features(features)
        .validate_all(bytes)
        .map_err(|e| e.to_string())?;
    let mut memories = 0;
    let mut exports = Vec::new();
    for item in Parser::new(0).parse_all(bytes) {
        match item.map_err(|e| e.to_string())? {
            Payload::ImportSection(section) if section.count() != 0 => {
                return Err("compute module imports a host item".into());
            }
            Payload::StartSection { .. } => return Err("compute module has a start section".into()),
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
                    exports.push((e.name, e.kind));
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
    exports.sort_by_key(|e| e.0);
    if memories != 1
        || exports
            != [
                ("memory", ExternalKind::Memory),
                ("raw_call", ExternalKind::Func),
                ("raw_words", ExternalKind::Global),
            ]
    {
        return Err("unexpected raw compute exports or memory count".into());
    }
    Ok(())
}
