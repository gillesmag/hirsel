//! FFI-15: a contained module's descriptor, its import table and the reverse
//! wrapper through which the engine calls each import's Hirsel target.
use super::*;
use hirsel_core_ir::release_recipe::ContainedImport;
use hirsel_core_layout::abi_layout::contained_v3::{self as v3, Lane};

/// One guest import as the entry object binds it: its names and lanes, and the
/// Hirsel function its wrapper calls.
#[derive(Serialize)]
pub(in crate::native_entry) struct Import {
    namespace: String,
    field: String,
    params: Vec<u8>,
    result: u8,
    target: String,
}

impl Import {
    pub(super) fn new(row: &ContainedImport) -> Self {
        Self {
            namespace: row.namespace.clone(),
            field: row.field.clone(),
            params: row.params.iter().map(|lane| lane.tag()).collect(),
            result: row.result.map_or(v3::RESULT_UNIT, Lane::tag),
            target: row.target.identity.symbol(),
        }
    }

    fn lanes(&self) -> impl Iterator<Item = Lane> + '_ {
        (self.params.iter()).map(|&tag| Lane::from_tag(tag).expect("an admitted lane tag"))
    }

    fn result(&self) -> Option<Lane> {
        Lane::from_tag(self.result)
    }
}

/// The module's artifact, in the read-execute segment at 64 KiB, and its
/// descriptor, which points at its import table.
pub(super) fn module_data(
    object: &mut ObjectModule,
    unwind: &mut Unwind,
    c_abi: CAbi,
    wrappers: &mut BTreeMap<String, FuncId>,
    index: usize,
    module: &Contained<'_>,
) -> Result<DataId> {
    let artifact = module
        .artifact
        .ok_or_else(|| format!("contained module {} was not compiled", module.pin))?;
    let signature = object.make_signature();
    let code = object
        .declare_function(
            &format!("hirsel.contained.artifact.{index}"),
            Linkage::Local,
            &signature,
        )
        .map_err(error)?;
    object
        .define_function_bytes(code, 1 << 16, artifact, &[])
        .map_err(error)?;
    let name = data::bytes(object, None, module.loan_area.as_bytes().to_vec(), 1)?;
    let imports = table(object, unwind, c_abi, wrappers, index, &module.imports)?;
    let mut bytes = vec![0; v3::MODULE_BYTES];
    for (offset, value) in [
        (v3::MODULE_LEN, artifact.len()),
        (v3::MODULE_LOAN_AREA_LEN, module.loan_area.len()),
        (v3::MODULE_IMPORT_COUNT, module.imports.len()),
    ] {
        bytes[offset..offset + 8].copy_from_slice(&(value as u64).to_le_bytes());
    }
    let mut data = DataDescription::new();
    data.define(bytes.into_boxed_slice());
    data.set_align(8);
    let code = object.declare_func_in_data(code, &mut data);
    data.write_function_addr(v3::MODULE_ARTIFACT, code);
    let name = object.declare_data_in_data(name, &mut data);
    data.write_data_addr(v3::MODULE_LOAN_AREA, name, 0);
    let operations = object
        .declare_data("hirsel_core_contained_ops", Linkage::Import, false, false)
        .map_err(error)?;
    let operations = object.declare_data_in_data(operations, &mut data);
    data.write_data_addr(v3::MODULE_OPERATIONS, operations, 0);
    if let Some(imports) = imports {
        let imports = object.declare_data_in_data(imports, &mut data);
        data.write_data_addr(v3::MODULE_IMPORTS, imports, 0);
    }
    define(object, &format!("hirsel.contained.module.{index}"), &data)
}

/// The import table, one row per import in binary order; none when the module
/// imports nothing, which leaves its address null.
fn table(
    object: &mut ObjectModule,
    unwind: &mut Unwind,
    c_abi: CAbi,
    wrappers: &mut BTreeMap<String, FuncId>,
    index: usize,
    imports: &[Import],
) -> Result<Option<DataId>> {
    if imports.is_empty() {
        return Ok(None);
    }
    let mut bytes = vec![0; imports.len() * v3::IMPORT_ROW_BYTES];
    let mut addresses = Vec::with_capacity(imports.len());
    for (row, import) in imports.iter().enumerate() {
        let at = row * v3::IMPORT_ROW_BYTES;
        for (offset, value) in [
            (v3::IMPORT_MOD_LEN, import.namespace.len()),
            (v3::IMPORT_FIELD_LEN, import.field.len()),
            (v3::IMPORT_PARAM_COUNT, import.params.len()),
        ] {
            bytes[at + offset..at + offset + 8].copy_from_slice(&(value as u64).to_le_bytes());
        }
        bytes[at + v3::IMPORT_RESULT_TAG] = import.result;
        let mut text = |bytes: &[u8]| {
            data::bytes(
                object,
                None,
                if bytes.is_empty() {
                    vec![0]
                } else {
                    bytes.to_vec()
                },
                1,
            )
        };
        let namespace = text(import.namespace.as_bytes())?;
        let field = text(import.field.as_bytes())?;
        let lanes = text(&import.params)?;
        let wrapper = match wrappers.get(&import.target) {
            Some(&wrapper) => wrapper,
            None => {
                let wrapper = invoke(object, unwind, c_abi, wrappers.len(), import)?;
                wrappers.insert(import.target.clone(), wrapper);
                wrapper
            }
        };
        addresses.push((at, namespace, field, lanes, wrapper));
    }
    let mut data = DataDescription::new();
    data.define(bytes.into_boxed_slice());
    data.set_align(8);
    for (at, namespace, field, lanes, wrapper) in addresses {
        let at = at as u32;
        for (offset, id) in [
            (v3::IMPORT_MOD_PTR, namespace),
            (v3::IMPORT_FIELD_PTR, field),
            (v3::IMPORT_LANES_PTR, lanes),
        ] {
            let global = object.declare_data_in_data(id, &mut data);
            data.write_data_addr(at + offset, global, 0);
        }
        let wrapper = object.declare_func_in_data(wrapper, &mut data);
        data.write_function_addr(at + v3::IMPORT_FN_PTR, wrapper);
    }
    define(object, &format!("hirsel.contained.imports.{index}"), &data).map(Some)
}

/// The reverse wrapper `invoke(ctx, state, memory_token, words, out, site)`
/// of one import target. It reads one `u64` carrier per lane, calls the target
/// directly with the memory token as its `GuestMemory` place, and writes the
/// result only when the call completes. Any failure, a recorded guest stop
/// included, returns `INVOKE_FAILED`; the frame tells the engine which.
fn invoke(
    object: &mut ObjectModule,
    unwind: &mut Unwind,
    c_abi: CAbi,
    index: usize,
    import: &Import,
) -> Result<FuncId> {
    let mut context = object.make_context();
    context.func.signature = signature(object, &[I64; 6], Some(I8));
    let id = object
        .declare_function(
            &format!("hirsel.contained.invoke.{index}"),
            Linkage::Local,
            &context.func.signature,
        )
        .map_err(error)?;
    let memory = Param::Address {
        place: PlaceTy::Value(Ty::Ptr(hirsel_core_layout::PtRef(0))),
        loan: Loan::Mut,
    };
    let params = std::iter::once(memory)
        .chain(
            import
                .lanes()
                .map(|lane| Param::Value(Ty::Scalar(lane.scalar()))),
        )
        .collect();
    let results = (import.result())
        .map(|lane| hirsel_core_ir::Result_::Value(Ty::Scalar(lane.scalar())))
        .into_iter()
        .collect();
    let target = NativeSignature::foreign(&Signature::new(params, results, None), object, c_abi);
    let mut frontend = FunctionBuilderContext::new();
    let mut f = Code {
        object,
        b: FunctionBuilder::new(&mut context.func, &mut frontend),
    };
    let entry = f.b.create_block();
    f.b.append_block_params_for_function_params(entry);
    f.b.switch_to_block(entry);
    let [ctx, _state, token, words, out, site] = f.b.block_params(entry)[..] else {
        unreachable!("the wrapper takes six words")
    };
    let memory = f.stack(8, 3);
    f.store(token, memory, 0);
    let mut args = vec![ctx, memory];
    for (lane, index) in import.lanes().zip(0..) {
        let bits = f.load(I64, words, index * 8);
        args.push(from_word(&mut f, bits, scalar_type(lane.scalar())));
    }
    args.push(site);
    let callee = f
        .object
        .declare_function(&import.target, Linkage::Import, &target.clif)
        .map_err(error)?;
    let callee = f.object.declare_func_in_func(callee, f.b.func);
    let call = f.b.ins().call(callee, &args);
    let carriers = f.b.inst_results(call).to_vec();
    let mut values = Vec::new();
    target.unpack(&mut f.b, &carriers, None, |value| values.push(value));
    let status = values.pop().expect("a Hirsel call returns its status");
    let (failed, done) = f.if_nonzero(status);
    f.b.switch_to_block(failed);
    let code = f.b.ins().iconst(I8, i64::from(v3::INVOKE_FAILED));
    f.b.ins().return_(&[code]);
    f.b.switch_to_block(done);
    if let Some(&value) = values.first() {
        let word = as_word(&mut f, value);
        f.store(word, out, 0);
    }
    let code = f.b.ins().iconst(I8, i64::from(v3::INVOKE_OK));
    f.b.ins().return_(&[code]);
    f.b.seal_all_blocks();
    f.b.finalize(f.object.target_config());
    unwind.define(object, id, &mut context).map_err(error)?;
    Ok(id)
}
