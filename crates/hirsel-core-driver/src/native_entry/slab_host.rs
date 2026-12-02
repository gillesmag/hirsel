//! The slab host's own entry object (Gavel CS-3): a C `main` that hands the
//! runtime's `hirsel_core_slab_main` its arguments and the table of every symbol a
//! slab image may import. A static executable has no dynamic symbol table to ask,
//! so the host carries its names itself, sorted, each with its linked address.
use super::*;
use cranelift_codegen::ir::InstBuilder;

/// One table row, `hirsel_pack::slab_host::HostSymbol`: the name's address and
/// length, then the symbol's address.
const ROW: usize = 24;

/// The host's start: `hirsel_pack::slab_host`, which only the pack composition
/// root (`hirsel-pack/src/native_archive.rs`) puts in a runtime archive.
pub(crate) const MAIN: &str = "hirsel_core_slab_main";

/// The object of a host that defines `names`.
pub(crate) fn emit(target: Target, names: &[String]) -> Result<Vec<u8>> {
    let mut sorted: Vec<&str> = names.iter().map(String::as_str).collect();
    sorted.sort_unstable();
    sorted.dedup();
    // The host's own start, which this object calls, is no image's import.
    sorted.retain(|&name| name != MAIN);
    let mut object = object(target)?;
    let text: Vec<u8> = sorted.iter().flat_map(|name| name.bytes()).collect();
    let text = data::bytes(&mut object, None, text, 1)?;
    let table = object
        .declare_data("hirsel_core_slab_symbols", Linkage::Local, false, false)
        .map_err(error)?;
    let mut rows = DataDescription::new();
    let mut bytes = vec![0; ROW * sorted.len().max(1)];
    let text_ref = object.declare_data_in_data(text, &mut rows);
    let mut at = 0i64;
    for (row, name) in sorted.iter().enumerate() {
        let offset = u32::try_from(ROW * row).map_err(error)?;
        rows.write_data_addr(offset, text_ref, at);
        bytes[ROW * row + 8..ROW * row + 16].copy_from_slice(&(name.len() as u64).to_le_bytes());
        let symbol = object
            .declare_data(name, Linkage::Import, false, false)
            .map_err(error)?;
        let symbol = object.declare_data_in_data(symbol, &mut rows);
        rows.write_data_addr(offset + 16, symbol, 0);
        at += name.len() as i64;
    }
    rows.define(bytes.into_boxed_slice());
    rows.set_align(8);
    object.define_data(table, &rows).map_err(error)?;

    let mut context = object.make_context();
    context.func.signature = signature(&object, &[I32, I64], Some(I32));
    let main = object
        .declare_function("main", Linkage::Export, &context.func.signature)
        .map_err(error)?;
    let mut frontend = FunctionBuilderContext::new();
    let mut f = Code {
        object: &mut object,
        b: FunctionBuilder::new(&mut context.func, &mut frontend),
    };
    let start = f.b.create_block();
    f.b.append_block_params_for_function_params(start);
    f.b.switch_to_block(start);
    let parameters = f.b.block_params(start).to_vec();
    let table = f.address(table);
    let count = f.constant(sorted.len() as u64);
    let status = f.value_call(MAIN, I32, &[parameters[0], parameters[1], table, count])?;
    f.b.ins().return_(&[status]);
    f.b.seal_all_blocks();
    f.b.finalize(f.object.target_config());
    object.define_function(main, &mut context).map_err(error)?;
    object.finish().object.write().map_err(error)
}
