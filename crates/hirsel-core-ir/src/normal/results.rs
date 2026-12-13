use super::*;

pub(super) fn results<'a>(inst: &'a Inst, body: &'a Body) -> impl Iterator<Item = ValueId> + 'a {
    let pair = |first, second| ([Some(first), second, None], &[][..]);
    let (fixed, variable): (_, &[ValueId]) = match *inst {
        Inst::Const { result, .. }
        | Inst::ReadStatic { result, .. }
        | Inst::FunctionRef { result, .. }
        | Inst::DescriptorRef { result, .. }
        | Inst::Unary { result, .. }
        | Inst::Binary { result, .. }
        | Inst::Compare { result, .. }
        | Inst::MulAdd { result, .. }
        | Inst::ScalarUnary { result, .. }
        | Inst::Read { result, .. }
        | Inst::UpdateMask { result, .. }
        | Inst::Pointer { result, .. }
        | Inst::Case { result, .. }
        | Inst::RegionOpen { result }
        | Inst::TryUnwrap { result, .. }
        | Inst::Share { to: result, .. }
        | Inst::LayoutConst { result, .. }
        | Inst::CompactWidth { result, .. }
        | Inst::FrameActive { result, .. }
        | Inst::SimdTernary { result, .. }
        | Inst::SimdShuffle { result, .. }
        | Inst::SimdExtract { result, .. }
        | Inst::Simd { result, .. } => pair(result, None),
        Inst::IntArith { result, flag, .. } | Inst::Convert { result, flag, .. } => {
            pair(result, flag)
        }
        Inst::Grow {
            result, available, ..
        } => pair(result, Some(available)),
        Inst::FrameAdmit {
            admitted,
            available,
            ..
        }
        | Inst::LimitEnter {
            admitted,
            available,
            ..
        } => pair(admitted, Some(available)),
        Inst::Alloc {
            result,
            available,
            region_entry,
            ..
        } => ([Some(result), Some(available), region_entry], &[]),
        Inst::Call { call } => (
            [None; 3],
            body.calls[call.index()]
                .results
                .get(&body.pools.values)
                .unwrap(),
        ),
        Inst::Address { .. }
        | Inst::Store { .. }
        | Inst::StorageLive { .. }
        | Inst::StorageDead { .. }
        | Inst::Free { .. }
        | Inst::FrameRefund { .. }
        | Inst::Copy { .. }
        | Inst::Move { .. }
        | Inst::SetCase { .. }
        | Inst::RegionClose { .. }
        | Inst::Trim { .. }
        | Inst::BuiltinUse { .. }
        | Inst::LoopIteration
        | Inst::LimitExit
        | Inst::Drop { .. }
        | Inst::Release { .. }
        | Inst::SeqPush { .. }
        | Inst::SeqPop { .. }
        | Inst::SeqTruncate { .. }
        | Inst::Exchange { .. }
        | Inst::Step { .. }
        | Inst::StackCheck { .. }
        | Inst::PromoteFrame { .. }
        | Inst::PutLanes { .. }
        | Inst::Prefetch { .. }
        | Inst::Closure { .. }
        | Inst::Carrier { .. } => ([None; 3], &[]),
    };
    fixed.into_iter().flatten().chain(variable.iter().copied())
}

pub fn abi_signature(module: &Module, signature: &Signature) -> ContentHash {
    let mut order = ModuleOrder::new(module);
    let mut out = Write::module(&mut order);
    out.abi = true;
    signature.write(&mut out);
    ContentHash::of_parts(SIGNATURE_DOMAIN, [&out.bytes[..]])
}

pub(super) fn validate_definitions(module: &Module, budget: &Debit<'_>) -> DecodeResult<()> {
    let malformed = || DecodeError::Malformed("noncanonical body");
    if module.functions.first().is_none_or(|f| f.body.is_none()) {
        return Err(malformed());
    }
    for f in &module.functions {
        if let Some(body) = &f.body {
            if body.blocks.is_empty() {
                return Err(malformed());
            }
            for term in &body.terminators {
                budget.check()?;
                if let Terminator::Switch { arms, .. } = term {
                    let arms = arms.get(&body.pools.arms).unwrap();
                    let scratch = budget.scratch();
                    let mut values = Vec::new();
                    scratch.reserve(&mut values, arms.len())?;
                    values.extend(arms.iter().map(|arm| arm.value));
                    values.sort_unstable();
                    if values.windows(2).any(|pair| pair[0] == pair[1]) {
                        return Err(malformed());
                    }
                }
            }
            let scratch = budget.scratch();
            let mut definitions = Vec::new();
            scratch.reserve(&mut definitions, body.values.len())?;
            definitions.resize(body.values.len(), false);
            let mut define = |v: ValueId| {
                budget.check()?;
                if std::mem::replace(&mut definitions[v.index()], true) {
                    return Err(malformed());
                }
                Ok(())
            };
            for block in &body.blocks {
                for &v in block.params.get(&body.pools.values).unwrap() {
                    define(v)?;
                }
                for inst in block.insts.get(&body.insts).unwrap() {
                    if let Inst::SimdShuffle { result, lanes, .. } = inst
                        && !lanes.fits(body.values[result.index()])
                    {
                        return Err(malformed());
                    }
                    for v in results(inst, body) {
                        define(v)?;
                    }
                }
            }
            if definitions.contains(&false) {
                return Err(malformed());
            }
        }
    }
    Ok(())
}
