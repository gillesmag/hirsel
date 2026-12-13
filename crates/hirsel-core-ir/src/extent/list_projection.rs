use super::*;

fn header(
    b: &Body,
    aliases: &HashMap<ValueId, (ValueId, PlaceTy)>,
    address: AddressId,
    word: SeqWord,
) -> Option<(AddressId, ValueId, PlaceTy)> {
    let a = &b.addresses[address.index()];
    if a.steps.get(&b.pools.steps)? != [Step::Field(0), Step::Seq(word)] {
        return None;
    }
    let AddressBase::Address(carrier) = a.base else {
        return None;
    };
    let (base, ty) = carrier_root(b, aliases, carrier)?;
    Some((carrier, base, ty))
}

fn carrier_root(
    b: &Body,
    aliases: &HashMap<ValueId, (ValueId, PlaceTy)>,
    carrier: AddressId,
) -> Option<(ValueId, PlaceTy)> {
    let row = &b.addresses[carrier.index()];
    let AddressBase::Value(mut header) = row.base else {
        return None;
    };
    if row.steps.len != 0 {
        return None;
    }
    while let Some(&(base, ty)) = aliases.get(&header)
        && row.ty == ty
    {
        header = base;
    }
    Some((header, row.ty))
}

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

pub(super) fn elements(b: &Body) -> HashMap<AddressId, AddressId> {
    let mut elements = HashMap::new();
    if !b
        .pools
        .steps
        .iter()
        .any(|step| *step == Step::Seq(SeqWord::Len))
    {
        return elements;
    }
    let mut evaluations = vec![0usize; b.addresses.len()];
    let mut aliases = HashMap::new();
    for inst in &b.insts {
        match *inst {
            Inst::Address { address, .. } => evaluations[address.index()] += 1,
            Inst::Pointer { result, address } => {
                let place = &b.addresses[address.index()];
                if let AddressBase::Value(base) = place.base
                    && place.steps.len == 0
                {
                    aliases.insert(result, (base, place.ty));
                }
            }
            _ => {}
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
        let Some((_, source, carrier)) = prefix
            .iter()
            .rev()
            .take_while(|i| reads_only(i))
            .find_map(|i| match *i {
                Inst::Read {
                    result,
                    address,
                    mode: ReadMode::Bits,
                } if result == *len => header(b, &aliases, address, SeqWord::Len),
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
                } => {
                    if let Some((row, base, ty)) = header(b, &aliases, address, SeqWord::Data)
                        && base == source
                        && ty == carrier
                    {
                        data = Some((result, row));
                    }
                }
                Inst::Address { address, .. } => {
                    if evaluations[address.index()] != 1 {
                        continue;
                    }
                    let place = &b.addresses[address.index()];
                    let row = match (place.base, place.steps.get(&b.pools.steps)) {
                        (AddressBase::Address(row), Some([Step::Deref, Step::Index(at)]))
                            if at == index
                                && carrier_root(b, &aliases, row) == Some((source, carrier)) =>
                        {
                            Some(row)
                        }
                        (AddressBase::Value(base), Some([Step::Index(at)])) if at == index => {
                            data.and_then(|(pointer, row)| (pointer == base).then_some(row))
                        }
                        _ => None,
                    };
                    if let Some(row) = row {
                        elements.insert(address, row);
                    }
                }
                _ => {}
            }
        }
    }
    elements
}
