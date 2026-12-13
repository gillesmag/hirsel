//! Function-local call references and reusable ABI buffers. Runtime declarations
//! are shared by the module, so lowering a call creates no temporary signature.
use super::*;
use cranelift_codegen::ir::{
    ArgumentPurpose, BlockArg, FuncRef, SigRef, StackSlot, StackSlotData, StackSlotKind, Value,
};
use std::{cell::RefCell, collections::HashMap, ops::Index};

pub(super) struct Imported {
    signature: abi::Signature,
    function: cranelift_module::FuncId,
}
#[derive(Default)]
pub(super) struct Imports {
    functions: HashMap<&'static str, Imported>,
    raise: Option<cranelift_module::FuncId>,
}

pub(super) struct Calls<'a> {
    imports: &'a RefCell<Imports>,
    c_abi: CAbi,
    references: HashMap<cranelift_module::FuncId, FuncRef>,
    indirect: HashMap<usize, SigRef>,
    pack_indirect: HashMap<usize, SigRef>,
    pub args: Vec<Value>,
    pub results: Vec<Value>,
    pub edges: [Vec<BlockArg>; 2],
    slot: Option<StackSlot>,
    by_value: Option<StackSlot>,
}
impl<'a> Calls<'a> {
    pub fn new(tables: &'a Tables<'_>, edge_arity: usize) -> Self {
        let args = tables
            .signatures
            .iter()
            .map(|s| s.clif.params.len())
            .max()
            .unwrap_or(0)
            .max(8);
        let results = tables
            .signatures
            .iter()
            .map(|s| s.results.len())
            .max()
            .unwrap_or(0);
        Self {
            imports: &tables.runtimes,
            c_abi: tables.c_abi,
            references: HashMap::new(),
            indirect: HashMap::new(),
            pack_indirect: HashMap::new(),
            args: Vec::with_capacity(args),
            results: Vec::with_capacity(results),
            edges: std::array::from_fn(|_| Vec::with_capacity(edge_arity)),
            slot: None,
            by_value: None,
        }
    }
    pub fn reference(
        &mut self,
        object: &mut ObjectModule,
        b: &mut FunctionBuilder<'_>,
        function: cranelift_module::FuncId,
    ) -> FuncRef {
        *self
            .references
            .entry(function)
            .or_insert_with(|| object.declare_func_in_func(function, b.func))
    }
    pub fn indirect(
        &mut self,
        b: &mut FunctionBuilder<'_>,
        key: usize,
        signature: &ir::Signature,
    ) -> SigRef {
        *self
            .indirect
            .entry(key)
            .or_insert_with(|| b.import_signature(signature.clone()))
    }
    pub fn pack_indirect(
        &mut self,
        b: &mut FunctionBuilder<'_>,
        key: usize,
        signature: &ir::Signature,
    ) -> SigRef {
        *self
            .pack_indirect
            .entry(key)
            .or_insert_with(|| b.import_signature(signature.clone()))
    }
    pub fn storage(&mut self, b: &mut FunctionBuilder<'_>, size: u32) -> Value {
        let size = size.max(8).next_multiple_of(8);
        let slot = if let Some(slot) = self.slot {
            b.func.sized_stack_slots[slot].size = b.func.sized_stack_slots[slot].size.max(size);
            slot
        } else {
            let slot =
                b.create_sized_stack_slot(StackSlotData::new(StackSlotKind::ExplicitSlot, size, 3));
            self.slot = Some(slot);
            slot
        };
        b.ins().stack_addr(types::I64, slot, 0)
    }
    pub fn c(
        &mut self,
        object: &mut ObjectModule,
        b: &mut FunctionBuilder<'_>,
        name: native_import::Symbol,
        params: &[Ty],
        results: &[Ty],
        args: &[Value],
    ) -> Result<NativeValues> {
        let structure = match name {
            hirsel_core_spawn => Some((5, 64)),
            hirsel_core_channel_new => Some((2, 32)),
            _ => None,
        };
        self.c_named(object, b, name.name(), structure, params, results, args)
    }
    /// A C call by symbol name, for engine entries outside the native import
    /// table; `structure` is a by-value descriptor argument's index and size.
    #[allow(clippy::too_many_arguments)]
    pub fn c_named(
        &mut self,
        object: &mut ObjectModule,
        b: &mut FunctionBuilder<'_>,
        name: &'static str,
        structure: Option<(usize, u32)>,
        params: &[Ty],
        results: &[Ty],
        args: &[Value],
    ) -> Result<NativeValues> {
        let arm = abi::aapcs64(self.c_abi);
        let imports = self.imports;
        let mut imports = imports.borrow_mut();
        if !imports.functions.contains_key(name) {
            let mut signature = abi::Signature::c(object, self.c_abi, params, results);
            if let Some((index, bytes)) = structure.filter(|_| !arm) {
                signature.clif.params[index + usize::from(signature.indirect)] =
                    AbiParam::special(types::I64, ArgumentPurpose::StructArgument(bytes));
            }
            let function = object
                .declare_function(name, Linkage::Import, &signature.clif)
                .map_err(error)?;
            imports.functions.insert(
                name,
                Imported {
                    signature,
                    function,
                },
            );
        }
        let imported = &imports.functions[name];
        let signature = &imported.signature;
        let storage = signature.indirect.then(|| self.storage(b, signature.size));
        let mut actual = std::mem::take(&mut self.args);
        actual.clear();
        if let Some(storage) = storage {
            actual.push(storage);
        }
        actual.extend_from_slice(args);
        if let Some((index, bytes)) = structure.filter(|_| arm) {
            // AAPCS64 passes a caller-owned copy by pointer. The descriptor
            // source may share ABI scratch with the result, so keep this copy
            // separate from the return buffer and from its original storage.
            let slot = if let Some(slot) = self.by_value {
                b.func.sized_stack_slots[slot].size =
                    b.func.sized_stack_slots[slot].size.max(bytes);
                slot
            } else {
                let slot = b.create_sized_stack_slot(StackSlotData::new(
                    StackSlotKind::ExplicitSlot,
                    bytes,
                    3,
                ));
                self.by_value = Some(slot);
                slot
            };
            let copy = b.ins().stack_addr(types::I64, slot, 0);
            b.emit_small_memory_copy(
                object.target_config(),
                copy,
                args[index],
                u64::from(bytes),
                8,
                8,
                true,
                ir::MemFlagsData::trusted(),
            );
            actual[index + usize::from(signature.indirect)] = copy;
        }
        let function = self.reference(object, b, imported.function);
        let inst = b.ins().call(function, &actual);
        self.args = actual;
        let mut inline = [Value::from_u32(0); 4];
        let mut spill = Vec::new();
        let returned: &[Value] = {
            let inst_results = b.inst_results(inst);
            if inst_results.len() <= inline.len() {
                inline[..inst_results.len()].copy_from_slice(inst_results);
                &inline[..inst_results.len()]
            } else {
                spill.extend_from_slice(inst_results);
                &spill
            }
        };
        let mut out = NativeValues::new();
        signature.unpack(b, returned, storage, |value| out.push(value));
        Ok(out)
    }
    pub fn raise(
        &mut self,
        object: &mut ObjectModule,
        b: &mut FunctionBuilder<'_>,
        context: Value,
        cause: Value,
    ) -> Result<()> {
        let imports = self.imports;
        let mut imports = imports.borrow_mut();
        let function = if let Some(function) = imports.raise {
            function
        } else {
            let mut signature = object.make_signature();
            signature.params.push(AbiParam::new(types::I64));
            signature.params.push(if abi::aapcs64(self.c_abi) {
                AbiParam::new(types::I64)
            } else {
                AbiParam::special(
                    types::I64,
                    ArgumentPurpose::StructArgument(super::memory_layout::CAUSE_BYTES as u32),
                )
            });
            let function = object
                .declare_function(hirsel_core_raise.name(), Linkage::Import, &signature)
                .map_err(error)?;
            imports.raise = Some(function);
            function
        };
        let reference = self.reference(object, b, function);
        b.ins().call(reference, &[context, cause]);
        Ok(())
    }
}
// Runtime rows keep their common small result list inline and spill dynamically
// past nine values. Internal function rows use the reusable buffer above.
pub(super) enum NativeValues {
    Inline { values: [Value; 9], len: usize },
    Spill(Vec<Value>),
}
impl NativeValues {
    fn new() -> Self {
        Self::Inline {
            values: [Value::from_u32(0); 9],
            len: 0,
        }
    }
    fn push(&mut self, value: Value) {
        match self {
            Self::Inline { values, len } if *len < values.len() => {
                values[*len] = value;
                *len += 1;
            }
            Self::Inline { values, len } => {
                let mut spilled = Vec::with_capacity(*len + 1);
                spilled.extend_from_slice(&values[..*len]);
                spilled.push(value);
                *self = Self::Spill(spilled);
            }
            Self::Spill(values) => values.push(value),
        }
    }
}
impl Index<usize> for NativeValues {
    type Output = Value;
    fn index(&self, index: usize) -> &Value {
        match self {
            Self::Inline { values, len } => &values[..*len][index],
            Self::Spill(values) => &values[index],
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn runtime_c_call_handles_more_than_nine_unpacked_results() {
        for (ty, clif_ty) in [
            (Ty::Scalar(Scalar::U8), types::I8),
            (Ty::Scalar(Scalar::U64), types::I64),
        ] {
            let target_isa = isa(
                Target::X86_64Linux,
                hirsel_core_ids::CodegenProfile::Dev,
                false,
            )
            .unwrap();
            let mut object = object_module(target_isa, "calls-arity-test").unwrap();
            let imports = RefCell::new(Imports::default());
            let mut calls = Calls {
                imports: &imports,
                c_abi: Target::X86_64Linux.c_abi(),
                references: HashMap::new(),
                indirect: HashMap::new(),
                pack_indirect: HashMap::new(),
                args: Vec::new(),
                results: Vec::new(),
                edges: [Vec::new(), Vec::new()],
                slot: None,
                by_value: None,
            };
            let mut sig = object.make_signature();
            sig.returns.push(AbiParam::new(clif_ty));
            let mut func = ir::Function::with_name_signature(ir::UserFuncName::user(0, 0), sig);
            let mut builder_cx = FunctionBuilderContext::new();
            {
                let mut b = FunctionBuilder::new(&mut func, &mut builder_cx);
                let entry = b.create_block();
                b.switch_to_block(entry);
                b.seal_block(entry);
                let results = [ty; 10];
                let values = calls
                    .c(&mut object, &mut b, hirsel_core_raise, &[], &results, &[])
                    .unwrap();
                let mut sum = values[0];
                for i in 1..10 {
                    sum = b.ins().iadd(sum, values[i]);
                }
                b.ins().return_(&[sum]);
                b.finalize(object.target_config());
            }
            cranelift_codegen::verify_function(&func, object.isa()).unwrap();
        }
    }
}
