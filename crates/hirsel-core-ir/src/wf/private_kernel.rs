//! Information flow for the closed set of operations admitted in private kernels.
//! Lengths and allocation addresses of borrowed byte buffers are public at entry.
//! Their contents, scalar parameters and direct-call results are private.
use crate::*;
use hirsel_core_ids::DefPath;
use hirsel_core_layout::{Body as ShapeBody, FieldTy};

fn byte_header(m: &Module, place: PlaceTy) -> bool {
    matches!(place, PlaceTy::Declared(id) if m.types[id.index()].name == "core@1/core/List[u8]")
}

fn plain_record(m: &Module, id: TypeId) -> bool {
    let shape = &m.types[id.index()];
    shape.finalizer.is_none()
        && matches!(&shape.body, ShapeBody::Record(fields)
        if fields.iter().all(|field| matches!(field.ty,
            FieldTy::Scalar(s) if !matches!(s, Scalar::F32 | Scalar::F64))))
}

// Strip only identity projections. A field, element, byte offset or a load
// from memory cannot turn an ordinary pointer into a borrowed buffer header.
fn origin(b: &Body, pointers: &[Option<AddressId>], mut address: AddressId) -> AddressBase {
    loop {
        let a = &b.addresses[address.index()];
        if a.steps.len != 0 {
            return AddressBase::Address(address);
        }
        match a.base {
            AddressBase::Address(parent) => address = parent,
            AddressBase::Value(v) if pointers[v.index()].is_some() => {
                address = pointers[v.index()].unwrap();
            }
            base => return base,
        }
    }
}

fn direct_slot(b: &Body, mut a: AddressId) -> Option<SlotId> {
    loop {
        let info = &b.addresses[a.index()];
        if info.steps.get(&b.pools.steps)?.contains(&Step::Deref) {
            return None;
        }
        match info.base {
            AddressBase::Slot(slot) => return Some(slot),
            AddressBase::Address(parent) => a = parent,
            AddressBase::Value(_) => return None,
        }
    }
}

/// Check the well-formed body after source lowering and scalar ABI selection.
/// A missing case refuses admission. All direct calls must resolve to another
/// checked kernel, including calls whose arguments are public.
pub fn check(
    m: &Module,
    b: &Body,
    sig: &Signature,
    checked: impl Fn(&DefPath) -> bool,
) -> Result<(), String> {
    if b.values.iter().any(|t| {
        matches!(t, Ty::Scalar(Scalar::F32 | Scalar::F64))
            || matches!(t, Ty::Vector(v) if !v.is_integer())
    }) {
        return Err("floating-point operations are outside the private kernel contract".into());
    }
    if sig.dest.is_some_and(|id| !plain_record(m, id))
        || sig.results.iter().any(|t| matches!(t, Ty::Ptr(_)))
        || sig.params.iter().any(|p| match *p {
            Param::Value(Ty::Ptr(_)) => true,
            Param::Value(_) => false,
            Param::Address { place, loan } => {
                loan != Loan::View
                    || !(byte_header(m, place)
                        || matches!(place, PlaceTy::Declared(id) if plain_record(m,id)))
            }
        })
    {
        return Err(
            "private kernels require value operands or immutable byte and scalar-record views"
                .into(),
        );
    }
    let entry = b.blocks[0].params.get(&b.pools.values).unwrap();
    let mut private = vec![false; b.values.len() + b.addresses.len()];
    let mut slots = vec![false; b.slots.len()];
    let mut pointers = vec![None; b.values.len()];
    let dest = sig.dest.map(|_| entry[0]);
    let public_buffers: Vec<_> = sig
        .params
        .iter()
        .zip(&entry[usize::from(dest.is_some())..])
        .filter_map(|(p, &v)| {
            matches!(p, Param::Address {place, loan: Loan::View} if byte_header(m, *place))
                .then_some(v)
        })
        .collect();
    let mut constants = vec![None; b.values.len()];
    for &v in entry {
        private[v.index()] = !matches!(b.values[v.index()], Ty::Ptr(_));
    }
    for i in &b.insts {
        if let Inst::Const { result, bits } = i {
            constants[result.index()] = Some(*bits);
        }
        if let Inst::Pointer { result, address } = i {
            pointers[result.index()] = Some(*address);
        }
        if let Inst::Call { call } = i {
            let call = &b.calls[call.index()];
            if m.signatures[call.signature.index()].dest.is_some()
                && let Some(&Arg::Address(address)) = call.args.get(&b.pools.args).unwrap().first()
                && let Some(slot) = direct_slot(b, address)
            {
                slots[slot.index()] = true;
            }
        }
        // Once an alias exists a callee or an indirect store can change a slot.
        if let Inst::Pointer { address, .. } = i
            && let Some(s) = direct_slot(b, *address)
        {
            slots[s.index()] = true;
        }
    }
    let base_origin = |base| match base {
        AddressBase::Address(a) => origin(b, &pointers, a),
        AddressBase::Value(v) => pointers[v.index()].map_or(base, |a| origin(b, &pointers, a)),
        AddressBase::Slot(_) => base,
    };
    let public_header = |address: AddressId| {
        let a = &b.addresses[address.index()];
        matches!(base_origin(a.base), AddressBase::Value(v) if public_buffers.contains(&v))
            && matches!(
                a.steps.get(&b.pools.steps).unwrap(),
                [Step::Field(0), Step::Seq(_)] | [Step::Seq(_)]
            )
    };
    let writable = |address: AddressId| {
        if direct_slot(b, address).is_some() {
            return true;
        }
        let a = &b.addresses[address.index()];
        matches!(base_origin(a.base), AddressBase::Value(v) if Some(v) == dest)
            && matches!(a.steps.get(&b.pools.steps).unwrap(), [] | [Step::Field(_)])
    };
    let operands: Vec<_> = b
        .insts
        .iter()
        .map(|i| crate::extent::operands(b, i))
        .collect();
    loop {
        let mut changed = false;
        for (i, (uses, defs)) in b.insts.iter().zip(&operands) {
            let taint = uses.iter().any(|&v| private[v]);
            let result_private = match *i {
                Inst::Read { address, .. } if !public_header(address) => {
                    taint || direct_slot(b, address).is_none_or(|s| slots[s.index()])
                }
                Inst::Store { address, value } => {
                    if private[value.index()]
                        && let Some(s) = direct_slot(b, address)
                        && !slots[s.index()]
                    {
                        slots[s.index()] = true;
                        changed = true;
                    }
                    false
                }
                Inst::Call { .. } => true,
                _ => taint,
            };
            for &v in defs {
                if result_private && !private[v] {
                    private[v] = true;
                    changed = true;
                }
            }
        }
        for edge in &b.edges {
            let args = edge.args.get(&b.pools.values).unwrap();
            let params = b.blocks[edge.target.index()]
                .params
                .get(&b.pools.values)
                .unwrap();
            for (arg, param) in args.iter().zip(params) {
                if private[arg.index()] && !private[param.index()] {
                    private[param.index()] = true;
                    changed = true;
                }
            }
        }
        if !changed {
            break;
        }
    }
    for (i, (uses, _)) in b.insts.iter().zip(&operands) {
        let taint = uses.iter().any(|&v| private[v]);
        match *i {
            Inst::Const { .. }
            | Inst::StorageLive { .. }
            | Inst::StorageDead { .. }
            | Inst::LayoutConst { .. }
            | Inst::Read { .. }
            | Inst::Pointer { .. }
            | Inst::Compare { .. }
            | Inst::Step { .. }
            | Inst::LoopIteration
            | Inst::StackCheck { .. }
            | Inst::BuiltinUse { .. }
            | Inst::SimdShuffle { .. }
            | Inst::SimdExtract { .. } => {}
            Inst::Address { address, .. } => {
                let steps = b.addresses[address.index()]
                    .steps
                    .get(&b.pools.steps)
                    .unwrap();
                if taint || steps.contains(&Step::Deref) {
                    return Err("private address or unchecked pointer indirection".into());
                }
            }
            Inst::Store { address, .. } if writable(address) => {}
            Inst::Unary { op, .. } if !taint || matches!(op, UnaryOp::BitNot | UnaryOp::Not) => {}
            Inst::Binary {
                op, left, right, ..
            } => {
                let allowed = match op {
                    BinaryOp::BitAnd | BinaryOp::BitOr | BinaryOp::BitXor => true,
                    BinaryOp::Shl | BinaryOp::Shr => constants[right.index()].is_some_and(|count| {
                        matches!(b.values[left.index()], Ty::Scalar(s) if count < s.size() * 8)
                    }),
                    _ => false,
                };
                if taint && !allowed {
                    return Err(format!(
                        "unsupported binary operation on private data: {op:?}"
                    ));
                }
            }
            Inst::IntArith { op, .. } if !taint || op != ArithOp::Div => {}
            Inst::Convert { mode, .. }
                if !taint || matches!(mode, ConvertMode::Widen | ConvertMode::Truncate) => {}
            Inst::Call { call } => {
                let call = &b.calls[call.index()];
                match call.callee {
                    Callee::Runtime(RtOp::CtBarrier) => continue,
                    Callee::Direct(f)
                        if checked(
                            &m.instances[m.functions[f.index()].instance.index()].definition,
                        ) => {}
                    _ => return Err("private kernel called an unchecked operation".into()),
                }
                let args = call.args.get(&b.pools.args).unwrap();
                let sig = &m.signatures[call.signature.index()];
                let start = usize::from(sig.dest.is_some());
                if start != 0 && !matches!(args[0], Arg::Address(a) if writable(a)) {
                    return Err("private result needs a local or caller-owned destination".into());
                }
                for (&arg, param) in args[start..].iter().zip(&sig.params) {
                    let Param::Address { place, loan } = *param else {
                        continue;
                    };
                    let Arg::Address(a) = arg else {
                        return Err("private call requires a proven view".into());
                    };
                    let public_shape = !byte_header(m, place)
                        || matches!(origin(b, &pointers, a), AddressBase::Value(v) if public_buffers.contains(&v));
                    if loan != Loan::View || !public_shape {
                        return Err(
                            "private call requires an immutable view with public shape".into()
                        );
                    }
                }
            }
            _ => return Err(format!("operation outside private kernel contract: {i:?}")),
        }
    }
    for end in &b.terminators {
        match *end {
            Terminator::Branch { condition, .. } if private[condition.index()] => {
                return Err("private branch or loop condition".into());
            }
            Terminator::Switch { value, .. } if private[value.index()] => {
                return Err("private switch".into());
            }
            Terminator::Raise {
                cause: RaiseCause::Bounds,
                ..
            } => {}
            Terminator::Raise { .. } => return Err("explicit failure in a private kernel".into()),
            _ => {}
        }
    }
    Ok(())
}
