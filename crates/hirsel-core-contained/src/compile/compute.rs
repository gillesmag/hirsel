//! Shape and feature policy on the bytes produced by LTO and section GC.
use std::collections::HashMap;
use wasmparser::{
    ConstExpr, DataKind, ElementItems, ElementKind, ExternalKind, FuncValidatorAllocations,
    Operator, Parser, Payload, RefType, ValType, ValidPayload, Validator, WasmFeatures,
};

mod stack;
pub use stack::{
    C_STACK_BYTES, CallGraph, ENGINE_FRAME_BYTES, ENGINE_SLOT_BYTES, ENGINE_STACK_BUDGET,
    EngineStack, StackRefusal, StackStep,
};

/// An export a compute module must hold: its name, kind, and for a function
/// its parameters and results.
pub type Export = (
    &'static str,
    ExternalKind,
    &'static [ValType],
    &'static [ValType],
);

const ABI: &[Export] = {
    use ExternalKind::{Func, Memory};
    use ValType::{I32, I64};
    &[
        ("hc_begin", Func, &[I32, I32, I64, I64, I64, I64], &[I32]),
        ("hc_close", Func, &[], &[I32]),
        ("hc_control", Func, &[], &[I32]),
        ("hc_detail", Func, &[I32], &[I32]),
        ("hc_release", Func, &[], &[I32]),
        ("hc_run", Func, &[], &[I32]),
        ("memory", Memory, &[], &[]),
    ]
};

/// Check a linked compute module behind the compute ABI and read its call
/// graph.
pub fn check_compute_abi(bytes: &[u8], pages: u32) -> Result<CallGraph, String> {
    check(bytes, pages, ABI)
}

/// The installed compiler's synthetic packet law has one extra private staging entry.
pub fn check_compute_packet_fixture_abi(bytes: &[u8], pages: u32) -> Result<CallGraph, String> {
    use ValType::I32;
    let mut exports = ABI.to_vec();
    exports.push(("hc_fixture_grants", ExternalKind::Func, &[], &[I32]));
    exports.sort_by_key(|row| row.0);
    check(bytes, pages, &exports)
}

/// The `i32.const` a constant expression holds, read as an address.
fn address(expr: &ConstExpr) -> Result<Option<u32>, String> {
    let mut ops = expr.get_operators_reader();
    let first = ops.read().map_err(|e| e.to_string())?;
    let second = ops.read().map_err(|e| e.to_string())?;
    Ok(match (first, second) {
        (Operator::I32Const { value }, Operator::End) => Some(value as u32),
        _ => None,
    })
}

/// Check a linked module that exports exactly `signatures`, sorted by name, and
/// read its call graph: the compute ABI's check for a module that holds some
/// other export set.
pub fn check_compute_exports(
    bytes: &[u8],
    pages: u32,
    signatures: &[Export],
) -> Result<CallGraph, String> {
    check(bytes, pages, signatures)
}

/// `signatures` is sorted by name.
fn check(bytes: &[u8], pages: u32, signatures: &[Export]) -> Result<CallGraph, String> {
    // The runtime archive's features (`compute-rt.json`). Tail calls stay out: F
    // transfers run on the loop (W12), so no call shrinks the engine stack (S2).
    let features = WasmFeatures::WASM1
        | WasmFeatures::SIGN_EXTENSION
        | WasmFeatures::BULK_MEMORY
        | WasmFeatures::SATURATING_FLOAT_TO_INT
        | WasmFeatures::SIMD;
    let mut validator = Validator::new_with_features(features);
    let mut allocations = FuncValidatorAllocations::default();
    let mut memories = 0;
    let mut exports = Vec::new();
    let mut types = Vec::new();
    let mut functions = Vec::new();
    let mut stack_pointer = None;
    let mut globals = 0;
    let mut table = Vec::new();
    let mut frames = Vec::new();
    let mut engine = Vec::new();
    let mut direct = Vec::new();
    let mut indirect = Vec::new();
    for item in Parser::new(0).parse_all(bytes) {
        let payload = item.map_err(|e| e.to_string())?;
        // Each body is validated one operator at a time to read its S2.1 weight.
        if let ValidPayload::Func(func, body) =
            validator.payload(&payload).map_err(|e| e.to_string())?
        {
            let mut func = func.into_validator(std::mem::take(&mut allocations));
            func.read_locals(&mut body.get_binary_reader())
                .map_err(|e| e.to_string())?;
            let mut reader = body.get_operators_reader().map_err(|e| e.to_string())?;
            let (mut ops, mut height) = (Vec::new(), 0);
            while !reader.eof() {
                let offset = reader.original_position();
                let op = reader.read().map_err(|e| e.to_string())?;
                func.op(offset, &op).map_err(|e| e.to_string())?;
                height = height.max(func.operand_stack_height());
                ops.push(op);
            }
            reader.finish().map_err(|e| e.to_string())?;
            engine.push(stack::engine_weight(func.len_locals(), height));
            allocations = func.into_allocations();
            let (frame, calls, types) = stack::function(&ops, stack_pointer)
                .map_err(|e| format!("compute function {}: {e}", frames.len()))?;
            frames.push(frame);
            direct.push(calls);
            indirect.push(types);
        }
        match payload {
            Payload::TypeSection(section) => {
                types = section
                    .into_iter_err_on_gc_types()
                    .collect::<Result<_, _>>()
                    .map_err(|e| e.to_string())?;
            }
            Payload::FunctionSection(section) => {
                functions = section
                    .into_iter()
                    .collect::<Result<_, _>>()
                    .map_err(|e| e.to_string())?;
            }
            Payload::ImportSection(section) if section.count() != 0 => {
                return Err("compute module imports a host item".into());
            }
            Payload::StartSection { .. } => return Err("compute module has a start section".into()),
            Payload::CustomSection(section) if section.name() != "hirsel.compute.v2" => {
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
            Payload::GlobalSection(section) => {
                for global in section {
                    let global = global.map_err(|e| e.to_string())?;
                    if global.ty.mutable {
                        if stack_pointer.is_some()
                            || global.ty.content_type != ValType::I32
                            || address(&global.init_expr)? != Some(C_STACK_BYTES)
                        {
                            return Err(
                                "compute stack pointer differs from its fixed C stack".into()
                            );
                        }
                        stack_pointer = Some(globals);
                    }
                    globals += 1;
                }
            }
            Payload::DataSection(section) => {
                for data in section {
                    let placed = match data.map_err(|e| e.to_string())?.kind {
                        DataKind::Active {
                            memory_index: 0,
                            offset_expr,
                        } => address(&offset_expr)?.is_some_and(|at| at >= C_STACK_BYTES),
                        _ => false,
                    };
                    if !placed {
                        return Err("compute static data is not placed above the C stack".into());
                    }
                }
            }
            Payload::ElementSection(section) => {
                for element in section {
                    let element = element.map_err(|e| e.to_string())?;
                    let (
                        ElementKind::Active {
                            table_index: None | Some(0),
                            offset_expr,
                        },
                        ElementItems::Functions(items),
                    ) = (element.kind, element.items)
                    else {
                        return Err("compute function table is not one placed list".into());
                    };
                    address(&offset_expr)?
                        .ok_or("compute function table is not one placed list")?;
                    for function in items {
                        table.push(function.map_err(|e| e.to_string())?);
                    }
                }
            }
            Payload::ExportSection(section) => {
                for export in section {
                    let e = export.map_err(|e| e.to_string())?;
                    exports.push((e.name, e.kind, e.index));
                }
            }
            _ => {}
        }
    }
    use ExternalKind::Func;
    let roots = exports
        .iter()
        .filter(|e| e.1 == Func)
        .map(|e| e.2)
        .collect();
    exports.sort_by_key(|e| e.0);
    if memories != 1 || exports.len() != signatures.len() {
        return Err("unexpected compute exports or memory count".into());
    }
    for ((name, kind, index), &(expected_name, expected_kind, params, results)) in
        exports.into_iter().zip(signatures)
    {
        if name != expected_name || kind != expected_kind {
            return Err(format!("unexpected compute export {name}"));
        }
        if kind == Func {
            let ty = &types[functions[index as usize] as usize];
            if ty.params() != params || ty.results() != results {
                return Err(format!("unexpected compute export signature {name}"));
            }
        }
    }
    // A call through the table may reach every entry whose signature matches.
    let mut reach: HashMap<u32, Vec<u32>> = HashMap::new();
    let mut calls = direct;
    for (callees, types_called) in calls.iter_mut().zip(indirect) {
        for ty in types_called {
            let entries = reach.entry(ty).or_insert_with(|| {
                table
                    .iter()
                    .copied()
                    .filter(|&f| {
                        types.get(functions[f as usize] as usize) == types.get(ty as usize)
                    })
                    .collect()
            });
            callees.extend_from_slice(entries);
        }
        callees.sort_unstable();
        callees.dedup();
    }
    Ok(CallGraph::new(frames, engine, calls, roots))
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
