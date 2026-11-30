//! An indexed raw address can name a list element only on the success edge
//! of the bounds check against that same header. A pointer load alone says
//! nothing about its backing.
use super::*;

fn header(b: &Body, address: AddressId, word: SeqWord) -> Option<(ValueId, PlaceTy)> {
    let a = &b.addresses[address.index()];
    if a.steps.get(&b.pools.steps)? != [Step::Field(0), Step::Seq(word)] {
        return None;
    }
    let AddressBase::Address(row) = a.base else {
        return None;
    };
    let row = &b.addresses[row.index()];
    let AddressBase::Value(header) = row.base else {
        return None;
    };
    (row.steps.len == 0).then_some((header, row.ty))
}

/// Instructions between the guard and the address may compute names, but
/// cannot replace the backing store or change the length.
fn reads_only(i: &Inst) -> bool {
    matches!(
        i,
        Inst::Address { .. }
            | Inst::Pointer { .. }
            | Inst::Read {
                mode: ReadMode::Bits,
                ..
            }
            | Inst::Compare { .. }
    )
}

pub(super) fn elements(b: &Body) -> HashMap<AddressId, (ValueId, PlaceTy)> {
    let mut elements = HashMap::new();
    if !b
        .pools
        .steps
        .iter()
        .any(|step| *step == Step::Seq(SeqWord::Data))
    {
        return elements;
    }
    let mut evaluations = vec![0usize; b.addresses.len()];
    for inst in &b.insts {
        if let Inst::Address { address, .. } = *inst {
            evaluations[address.index()] += 1;
        }
    }
    let preds = predecessors(b);
    for (bi, term) in b.terminators.iter().enumerate() {
        let Terminator::Branch { condition, yes, no } = *term else {
            continue;
        };
        let target = b.edges[yes.index()].target.index();
        if b.edges[no.index()].target.index() == target || preds[target].len() != 1 {
            continue;
        }
        let block = b.blocks[bi].insts.get(&b.insts).unwrap();
        let Some((
            Inst::Compare {
                result,
                op: CompareOp::Lt,
                left: index,
                right: len,
            },
            prefix,
        )) = block.split_last()
        else {
            continue;
        };
        if *result != condition
            || b.values[index.index()] != Ty::Scalar(hirsel_core_layout::Scalar::U64)
        {
            continue;
        }
        let Some(source) =
            prefix
                .iter()
                .rev()
                .take_while(|i| reads_only(i))
                .find_map(|i| match *i {
                    Inst::Read {
                        result,
                        address,
                        mode: ReadMode::Bits,
                    } if result == *len => header(b, address, SeqWord::Len),
                    _ => None,
                })
        else {
            continue;
        };
        let mut data = None;
        for inst in b.blocks[target]
            .insts
            .get(&b.insts)
            .unwrap()
            .iter()
            .take_while(|i| reads_only(i))
        {
            match *inst {
                Inst::Read {
                    result,
                    address,
                    mode: ReadMode::Bits,
                } if header(b, address, SeqWord::Data) == Some(source) => data = Some(result),
                Inst::Address { address, .. } => {
                    let place = &b.addresses[address.index()];
                    if matches!(place.base, AddressBase::Value(v) if Some(v) == data)
                        && place.steps.get(&b.pools.steps) == Some(&[Step::Index(*index)][..])
                        && evaluations[address.index()] == 1
                    {
                        elements.insert(address, source);
                    }
                }
                _ => {}
            }
        }
    }
    elements
}
