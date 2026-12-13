use crate::{
    AddressBase, AddressId, ArithMode, ArithOp, Body, CompareOp, Inst, Module, PlaceTy, Step,
    Terminator, ValueId, failure, ir::for_each_successor,
};
use hirsel_core_layout::{FieldTy, Scalar, Ty};

#[derive(Clone, Copy)]
pub struct Fill {
    pub index: ValueId,
    pub bound: ValueId,
    pub access: FillAccess,
    pub byte: Option<ValueId>,
    pub store: AddressId,
    pub stride: u64,
    pub next: ValueId,
}

#[derive(Clone, Copy)]
pub enum FillAccess {
    Byte { base: ValueId, offset: ValueId },
    Carrier { address: AddressId },
}

pub fn fills(module: &Module, body: &Body) -> Vec<Option<Fill>> {
    if !body.blocks.iter().any(|b| {
        matches!(b.insts.get(&body.insts), Some([_, _, Inst::Store { value, .. }, _]) if matches!(body.values[value.index()], Ty::Scalar(_)))
    }) {
        return Vec::new();
    }
    let constants = failure::constants(body);
    let mut predecessors = vec![0usize; body.blocks.len()];
    for block in 0..body.blocks.len() {
        for_each_successor(body, block, |next| predecessors[next.index()] += 1);
    }
    body.blocks
        .iter()
        .enumerate()
        .map(|(block, b)| {
            let [
                base,
                Inst::Address {
                    address,
                    fail: None,
                },
                Inst::Store {
                    address: store,
                    value: byte,
                },
                Inst::IntArith {
                    result: next,
                    flag: None,
                    op: ArithOp::Add,
                    mode: ArithMode::Wrapping,
                    left: index,
                    right: one,
                },
            ] = b.insts.get(&body.insts)?
            else {
                return None;
            };
            let Ty::Scalar(scalar) = body.values[byte.index()] else {
                return None;
            };
            let stride = scalar.size();
            let byte = if scalar == Scalar::U8 {
                Some(*byte)
            } else {
                (constants[byte.index()] == Some(0)).then_some(())?;
                None
            };
            if block == 0
                || predecessors[block] != 1
                || b.params.len != 0
                || address != store
                || constants[one.index()] != Some(1)
                || body.values[index.index()] != Ty::Scalar(Scalar::U64)
            {
                return None;
            }
            let a = &body.addresses[address.index()];
            if a.ty != PlaceTy::Value(Ty::Scalar(scalar)) {
                return None;
            }
            let steps = a.steps.get(&body.pools.steps)?;
            let access = match (base, a.base, steps) {
                (
                    Inst::IntArith {
                        result,
                        flag: None,
                        op: ArithOp::Mul,
                        mode: ArithMode::Wrapping,
                        left,
                        right,
                    },
                    AddressBase::Value(base),
                    [Step::Byte(offset)],
                ) if left == index
                    && result == offset
                    && constants[right.index()] == Some(stride) =>
                {
                    FillAccess::Byte {
                        base,
                        offset: *offset,
                    }
                }
                (
                    Inst::Address {
                        address,
                        fail: None,
                    },
                    AddressBase::Address(carrier),
                    [Step::Deref, Step::Index(at)],
                ) if *address == carrier && at == index => {
                    let carrier_place = &body.addresses[carrier.index()];
                    let PlaceTy::Declared(row) = carrier_place.ty else {
                        return None;
                    };
                    if matches!(carrier_place.base, AddressBase::Address(_))
                        || !carrier_place
                            .steps
                            .get(&body.pools.steps)?
                            .iter()
                            .all(|step| matches!(step, Step::Field(_)))
                    {
                        return None;
                    }
                    let fields = module.types[row.index()].fields(None)?;
                    let [field] = fields else { return None };
                    let FieldTy::Seq(item) = field.ty.projection_type(&module.types) else {
                        return None;
                    };
                    if item.as_ref() != &FieldTy::Scalar(scalar) {
                        return None;
                    }
                    FillAccess::Carrier { address: carrier }
                }
                _ => return None,
            };
            let Terminator::Jump(back) = body.terminators[block] else {
                return None;
            };
            let back = &body.edges[back.index()];
            if back.args.get(&body.pools.values)? != [*next] {
                return None;
            }
            let header = back.target.index();
            if body.blocks[header].params.get(&body.pools.values)? != [*index] {
                return None;
            }
            let [
                Inst::Compare {
                    result: condition,
                    op: CompareOp::Lt,
                    left,
                    right: bound,
                },
            ] = body.blocks[header].insts.get(&body.insts)?
            else {
                return None;
            };
            let Terminator::Branch {
                condition: tested,
                yes,
                no,
            } = body.terminators[header]
            else {
                return None;
            };
            if left != index
                || tested != *condition
                || matches!(access, FillAccess::Byte { offset, .. } if *bound == offset)
                || bound == next
                || body.edges[yes.index()].target.index() != block
                || body.edges[no.index()].target.index() == block
            {
                return None;
            }
            Some(Fill {
                index: *index,
                bound: *bound,
                access,
                byte,
                store: *store,
                stride,
                next: *next,
            })
        })
        .collect()
}
