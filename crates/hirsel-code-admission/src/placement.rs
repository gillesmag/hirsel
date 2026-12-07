//! The package binds a placement by passing named descriptors to the toolchain
//! Runner's launch_factory in its Serve entry. Read the operands from that
//! call in both the checked source module and the admitted normal form.
use hirsel_core_ids::PackageId;
use hirsel_core_ir::{
    AddressBase, Arg, Callee, FuncId, Inst, Module, ValueId,
    decode::{Debit, DecodeError, DecodeResult},
};

pub fn runner_member(path: &hirsel_core_ids::DefPath, name: &str, toolchain: bool) -> bool {
    path.0.name == name
        && path.0.modules == ["runner"]
        && path.0.package.is_toolchain_runner(toolchain)
}

pub struct Descriptor<'a> {
    pub function: FuncId,
    pub source: FuncId,
    pub name: &'a [u8],
}

pub fn from_root<'a>(
    module: &'a Module,
    entry: FuncId,
    toolchain: impl Fn(&PackageId) -> bool,
    budget: &Debit<'_>,
) -> DecodeResult<Option<[Descriptor<'a>; 3]>> {
    let Some((body, args)) = call(module, entry, "launch_factory", toolchain, budget)? else {
        return Ok(None);
    };
    let [
        ..,
        Arg::Value(place),
        Arg::Value(schema),
        Arg::Value(factory),
    ] = args
    else {
        return Err(DecodeError::Malformed("invalid placement call operands"));
    };
    Ok(Some([
        descriptor(module, body, *place, budget)?,
        descriptor(module, body, *schema, budget)?,
        descriptor(module, body, *factory, budget)?,
    ]))
}

pub fn activation_registration<'a>(
    module: &'a Module,
    toolchain: impl Fn(&PackageId) -> bool,
    budget: &Debit<'_>,
) -> DecodeResult<Option<Descriptor<'a>>> {
    let Some((body, args)) = call(module, FuncId(0), "bound_place", toolchain, budget)? else {
        return Ok(None);
    };
    let [.., Arg::Value(registration), Arg::Value(_)] = args else {
        return Err(DecodeError::Malformed(
            "invalid placement activation operands",
        ));
    };
    descriptor(module, body, *registration, budget).map(Some)
}

fn call<'a>(
    module: &'a Module,
    entry: FuncId,
    name: &str,
    toolchain: impl Fn(&PackageId) -> bool,
    budget: &Debit<'_>,
) -> DecodeResult<Option<(&'a hirsel_core_ir::Body, &'a [Arg])>> {
    let body = module.functions[entry.index()]
        .body
        .as_ref()
        .ok_or(DecodeError::Malformed("Serve root has no body"))?;
    let mut selected = None;
    for call in &body.calls {
        budget.check()?;
        let Callee::Direct(target) = call.callee else {
            continue;
        };
        let path = &module.instances[module.functions[target.index()].instance.index()].definition;
        if !runner_member(path, name, toolchain(&path.0.package)) {
            continue;
        }
        if selected.is_some() {
            return Err(DecodeError::Malformed(
                "Serve has more than one placement call",
            ));
        }
        let args = call
            .args
            .get(&body.pools.args)
            .ok_or(DecodeError::Malformed("invalid placement call operands"))?;
        selected = Some((body, args));
    }
    Ok(selected)
}

pub(super) fn descriptor<'a>(
    module: &'a Module,
    body: &hirsel_core_ir::Body,
    mut value: ValueId,
    budget: &Debit<'_>,
) -> DecodeResult<Descriptor<'a>> {
    // StaticFn crosses the call ABI as a word. The front reinterprets the
    // descriptor pointer by storing it and reading its bits from the same slot.
    // Follow only that uninterrupted sequence within one basic block.
    for block in &body.blocks {
        budget.check()?;
        let insts = block
            .insts
            .get(&body.insts)
            .ok_or(DecodeError::Malformed("invalid Serve block"))?;
        for instructions in insts.windows(4) {
            budget.check()?;
            if let [
                Inst::Store {
                    address: slot,
                    value: ptr,
                },
                Inst::Pointer {
                    result: pointer,
                    address: from,
                },
                Inst::Address {
                    address,
                    fail: None,
                },
                Inst::Read {
                    result,
                    address: read,
                    mode: hirsel_core_ir::ReadMode::Bits,
                },
            ] = instructions
                && *result == value
                && from == slot
                && read == address
                && let target = &body.addresses[read.index()]
                && target.steps.len == 0
                && target.base == AddressBase::Value(*pointer)
                && matches!(body.addresses[slot.index()].base, AddressBase::Slot(_))
            {
                value = *ptr;
                break;
            }
        }
    }
    for inst in &body.insts {
        budget.check()?;
        if let Inst::DescriptorRef {
            result,
            function,
            identity,
            ..
        } = *inst
            && result == value
        {
            let name = module.statics[identity.index()]
                .literal_bytes()
                .ok_or(DecodeError::Malformed("invalid Serve descriptor name"))?;
            return Ok(Descriptor {
                function,
                source: source_member(module, function, budget)?,
                name,
            });
        }
    }
    Err(DecodeError::Malformed(
        "Serve requires three named placement members",
    ))
}

fn source_member(module: &Module, function: FuncId, budget: &Debit<'_>) -> DecodeResult<FuncId> {
    let descriptor = &module.functions[function.index()];
    let path = &module.instances[descriptor.instance.index()].definition.0;
    let Some((source, _)) = path.name.split_once("$callable[") else {
        return Ok(function);
    };
    let mut target = None;
    for call in descriptor.body.iter().flat_map(|body| &body.calls) {
        budget.check()?;
        let Callee::Direct(function) = call.callee else {
            continue;
        };
        let member = &module.instances[module.functions[function.index()].instance.index()]
            .definition
            .0;
        if member.name == source && member.modules == path.modules && member.package == path.package
        {
            if target
                .replace(function)
                .is_some_and(|prior| prior != function)
            {
                return Err(DecodeError::Malformed("ambiguous Serve descriptor target"));
            }
        }
    }
    target.ok_or(DecodeError::Malformed(
        "Serve descriptor lacks its checked function",
    ))
}

pub fn replay_adapter_identity(member: &hirsel_core_ir::Identity) -> hirsel_core_ir::Identity {
    let mut adapter = member.clone();
    adapter.definition.item_mut().name.push_str("$replay_entry");
    adapter
}

pub fn adapter_identity(member: &hirsel_core_ir::Identity) -> hirsel_core_ir::Identity {
    let mut adapter = member.clone();
    adapter.definition.item_mut().name.push_str("$pack_export");
    adapter
}
