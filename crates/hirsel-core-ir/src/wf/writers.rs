use super::*;

pub(super) fn body(
    m: &Module,
    sig: &Signature,
    b: &Body,
    scratch: &Debit<'_>,
) -> Result<(), Error> {
    let writer = |name: usize| matches!(b.values.get(name), Some(Ty::Ptr(pt)) if matches!(m.pointees[pt.index()], Pointee::Writer(_)));
    if !(0..b.values.len()).any(writer) {
        return Ok(());
    }

    let mut readonly = Vec::new();
    scratch.reserve(&mut readonly, b.values.len())?;
    readonly.resize(b.values.len(), false);
    let entry = b.blocks[0]
        .params
        .get(&b.pools.values)
        .expect("checked entry");
    for (param, v) in sig
        .params
        .iter()
        .zip(&entry[usize::from(sig.dest.is_some())..])
    {
        readonly[v.index()] = writer(v.index())
            && matches!(
                param,
                Param::Borrow {
                    loan: Loan::View,
                    ..
                }
            );
    }
    loop {
        scratch.check()?;
        let mut changed = false;
        for edge in &b.edges {
            let from = edge
                .args
                .get(&b.pools.values)
                .ok_or_else(|| Error::Invalid("writer edge arguments outside pool".into()))?;
            let to = b
                .blocks
                .get(edge.target.index())
                .and_then(|block| block.params.get(&b.pools.values))
                .ok_or_else(|| Error::Invalid("unknown writer edge target".into()))?;
            for (v, p) in from.iter().zip(to) {
                if readonly.get(v.index()) == Some(&true) {
                    let bit = readonly
                        .get_mut(p.index())
                        .ok_or_else(|| Error::Invalid("unknown writer block argument".into()))?;
                    changed |= !*bit;
                    *bit = true;
                }
            }
        }
        if !changed {
            break;
        }
    }

    for (bi, block) in b.blocks.iter().enumerate() {
        for inst in block.insts.get(&b.insts).expect("checked block") {
            scratch.check()?;
            if let Inst::Call { call } = *inst {
                let call = &b.calls[call.index()];
                let callee = &m.signatures[call.signature.index()];
                let args = call.args.get(&b.pools.args).expect("checked arguments");
                let skip = usize::from(matches!(call.callee, Callee::Closure(_)));
                for (arg, param) in args
                    .iter()
                    .skip(usize::from(callee.dest.is_some()))
                    .zip(&callee.params[skip..])
                {
                    let Arg::Value(v) = *arg else { continue };
                    if !writer(v.index()) {
                        continue;
                    }
                    need(
                        matches!(
                            call.callee,
                            Callee::Direct(_)
                                | Callee::Indirect(_)
                                | Callee::Closure(_)
                                | Callee::Runtime(
                                    RtOp::WriterLast { .. }
                                        | RtOp::WriterCompleted { .. }
                                        | RtOp::WriterPush { .. }
                                        | RtOp::WriterCloseSequence { .. }
                                        | RtOp::WriterPlain { .. }
                                        | RtOp::WriterAppend { .. }
                                        | RtOp::WriterEmitLeaf(_)
                                        | RtOp::WriterEmitPlain { .. }
                                        | RtOp::WriterCase { .. }
                                        | RtOp::WriterField { .. }
                                        | RtOp::WriterFieldScalar { .. }
                                        | RtOp::WriterFieldValue { .. }
                                        | RtOp::WriterFinishRecord { .. }
                                        | RtOp::WriterCloseText
                                        | RtOp::WriterScalar
                                )
                        ),
                        || format!("b{bi}: a writer requires a checked callee"),
                    )
                    .map_err(Error::Invalid)?;
                    refuse(
                        !readonly[v.index()]
                            || matches!(
                                param,
                                Param::Borrow {
                                    loan: Loan::View,
                                    ..
                                }
                            ),
                        RefusalKind::WriteThroughShared,
                        || "a read loan cannot give mutable writer authority".into(),
                    )
                    .map_err(|r| Error::Own(r.in_block(bi)))?;
                }
                continue;
            }

            let mut used = false;
            let mut defined = false;
            crate::extent::visit_operands(b, inst, |u| used |= writer(u), |d| defined |= writer(d));
            need(!used && !defined, || {
                format!("b{bi}: writer handle outside a writer operation")
            })
            .map_err(Error::Invalid)?;
        }
    }
    Ok(())
}
