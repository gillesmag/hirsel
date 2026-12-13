use super::*;

impl RtOp {
    pub fn check_call_sig(
        self,
        module: &Module,
        recipes: &[hirsel_core_layout::RecipeRow],
        sig: &Signature,
    ) -> bool {
        if let RtOp::BuildStream { callback, output } = self {
            if writer_build(module, recipes, callback, output).is_none()
                || sig.dest != Some(output)
                || sig.anchors.as_slice()
                    != [crate::Kept {
                        into: crate::Held::Result,
                        from: crate::KeptFrom::Region(0),
                        fields: vec![],
                    }]
                || sig.never
            {
                return false;
            }
        } else if let RtOp::FinishBuilder { input, output, .. } = self {
            let target =
                hirsel_core_layout::writer::clone::locator_target(&module.types, TypeRef(output.0));
            let sealed = module
                .types
                .get(input.index())
                .filter(|row| row.repr == Repr::Scoped && row.finalizer.is_none())
                .and_then(|row| row.fields(None))
                .and_then(|fields| match fields {
                    [f] => match &f.ty {
                        FieldTy::SealedBuilder(t) => Some(t.as_ref()),
                        _ => None,
                    },
                    _ => None,
                });
            if sealed.is_none()
                || sealed != target
                || sig.dest != Some(output)
                || sig.never
                || sig.anchors.as_slice() != super::super::writer_lookup_anchors()
            {
                return false;
            }
        } else if let RtOp::WriterPlain { input, output, .. } = self {
            let buffer = module.types.get(output.index()).is_some_and(|row| {
                row.repr == Repr::Scoped && row.finalizer.is_none()
                    && matches!(row.fields(None), Some([f]) if matches!(&f.ty, FieldTy::View(v) if matches!(&**v, FieldTy::Seq(e) if **e == FieldTy::Scalar(Scalar::U8))))
            });
            if !buffer
                || sig.dest != Some(output)
                || sig.never
                || sig.anchors.as_slice() != super::super::writer_lookup_anchors()
                || hirsel_core_layout::writer::extent::plain_stride(
                    &module.types,
                    recipes,
                    TypeRef(input.0),
                )
                .is_none()
            {
                return false;
            }
        } else if let RtOp::WriterLast { output } | RtOp::WriterCompleted { output } = self {
            if sig.dest != Some(output)
                || sig.never
                || sig.anchors.as_slice() != super::super::writer_lookup_anchors()
            {
                return false;
            }
        } else if let RtOp::SealBuilder { input, output } = self {
            let buffer = module.types.get(input.index()).is_some_and(|row| {
                row.repr == Repr::Scoped && row.finalizer.is_none()
                    && matches!(row.fields(None), Some([f]) if matches!(&f.ty, FieldTy::Mut(m) if matches!(&**m, FieldTy::Seq(e) if **e == FieldTy::Scalar(Scalar::U8))))
            });
            let sealed = module
                .types
                .get(output.index())
                .filter(|row| row.repr == Repr::Scoped && row.finalizer.is_none())
                .and_then(|row| row.fields(None))
                .is_some_and(
                    |fields| matches!(fields, [f] if matches!(f.ty, FieldTy::SealedBuilder(_))),
                );
            if !buffer
                || !sealed
                || sig.dest != Some(output)
                || sig.never
                || sig.anchors.as_slice() != super::super::writer_lookup_anchors()
            {
                return false;
            }
        } else if let RtOp::FreezeSpan { input, output } = self {
            let buffer = module.types.get(input.index()).is_some_and(|row| {
                row.repr == Repr::Scoped && row.finalizer.is_none()
                    && matches!(row.fields(None), Some([f]) if matches!(&f.ty, FieldTy::Mut(m) if matches!(&**m, FieldTy::Seq(e) if **e == FieldTy::Scalar(Scalar::U8))))
            });
            let target =
                hirsel_core_layout::writer::clone::locator_target(&module.types, TypeRef(output.0));
            if !buffer
                || !matches!(target, Some(FieldTy::FixedSpan(_)))
                || sig.dest != Some(output)
                || sig.never
                || sig.anchors.as_slice() != super::super::writer_lookup_anchors()
            {
                return false;
            }
        } else if let RtOp::LocatorStep { input, output } = self {
            if sig.dest != Some(output)
                || sig.never
                || !sig.anchors.is_empty()
                || hirsel_core_layout::writer::element::table(
                    &module.types,
                    recipes,
                    TypeRef(input.0),
                    TypeRef(output.0),
                )
                .is_none()
            {
                return false;
            }
        } else if let RtOp::SeqIndexElement { input, output } = self {
            if sig.dest != Some(output)
                || sig.never
                || !sig.anchors.is_empty()
                || hirsel_core_layout::writer::element::seq_index_table(
                    &module.types,
                    recipes,
                    TypeRef(input.0),
                    TypeRef(output.0),
                )
                .is_none()
            {
                return false;
            }
        } else if matches!(
            self,
            RtOp::WriterPush { .. }
                | RtOp::WriterScalar
                | RtOp::WriterAppend { .. }
                | RtOp::WriterEmitLeaf(_)
                | RtOp::WriterEmitPlain { .. }
                | RtOp::WriterCase { .. }
                | RtOp::WriterField { .. }
                | RtOp::WriterFieldScalar { .. }
                | RtOp::WriterFieldValue { .. }
                | RtOp::WriterFinishRecord { .. }
                | RtOp::WriterCloseText
                | RtOp::WriterCloseSequence { .. }
        ) {
            if sig.dest.is_some()
                || sig.never
                || sig.anchors.as_slice() != [super::super::writer_input_anchor()]
            {
                return false;
            }
            if let RtOp::WriterPush { input } = self
                && !rows::text_bytes(module, input)
            {
                return false;
            }
            if let RtOp::WriterCase { row, case } = self
                && !hirsel_core_layout::writer::encode::record_plan(
                    &module.types,
                    TypeRef(row.0),
                    case,
                )
                .is_some_and(|plan| plan.is_variant)
            {
                return false;
            }
            if let RtOp::WriterFinishRecord { row, case } = self
                && hirsel_core_layout::writer::encode::record_plan(
                    &module.types,
                    TypeRef(row.0),
                    case,
                )
                .is_none()
            {
                return false;
            }
            if let RtOp::WriterField {
                row,
                case,
                field,
                callback,
            } = self
            {
                let valid = hirsel_core_layout::writer::encode::record_plan(
                    &module.types,
                    TypeRef(row.0),
                    case,
                )
                .and_then(|plan| {
                    let shape = module.types.get(row.index())?;
                    let fields = shape.fields(plan.is_variant.then_some(case))?;
                    let expected = &fields.get(field as usize)?.ty;
                    let cb = writer_callback(module, recipes, callback)?;
                    Some(cb.element == expected)
                })
                .unwrap_or(false);
                if !valid {
                    return false;
                }
            }
            if let RtOp::WriterFieldScalar {
                row,
                case,
                field,
                scalar,
            } = self
            {
                let valid = hirsel_core_layout::writer::encode::record_plan(
                    &module.types,
                    TypeRef(row.0),
                    case,
                )
                .and_then(|plan| {
                    let shape = module.types.get(row.index())?;
                    let fields = shape.fields(plan.is_variant.then_some(case))?;
                    Some(fields.get(field as usize)?.ty == FieldTy::Scalar(scalar))
                })
                .unwrap_or(false);
                if !valid {
                    return false;
                }
            }
            if let RtOp::WriterFieldValue {
                row,
                case,
                field,
                input,
            } = self
                && hirsel_core_layout::writer::encode::field_table(
                    &module.types,
                    recipes,
                    TypeRef(row.0),
                    case,
                    field,
                    TypeRef(input.0),
                )
                .is_none()
            {
                return false;
            }
        } else if let RtOp::LocatorElement { input, output } = self {
            if sig.dest != Some(output)
                || sig.never
                || !sig.anchors.is_empty()
                || hirsel_core_layout::writer::element::table(
                    &module.types,
                    recipes,
                    TypeRef(input.0),
                    TypeRef(output.0),
                )
                .is_none()
            {
                return false;
            }
        } else if let RtOp::LocatorField {
            input,
            output,
            case,
            field,
        } = self
        {
            if sig.dest != Some(output)
                || sig.never
                || !sig.anchors.is_empty()
                || hirsel_core_layout::writer::projection::table(
                    &module.types,
                    recipes,
                    TypeRef(input.0),
                    TypeRef(output.0),
                    case,
                    field,
                )
                .is_none()
            {
                return false;
            }
        } else if let RtOp::SequenceOffsets { input, output } = self {
            use hirsel_core_layout::writer::{clone::locator_target, extent::offsets_table};
            let dest = locator_target(&module.types, TypeRef(output.0));
            if !matches!(dest, Some(FieldTy::FixedSpan(e)) if **e == FieldTy::Scalar(Scalar::U64))
                || offsets_table(&module.types, recipes, TypeRef(input.0)).is_none()
                || sig.dest != Some(output)
                || sig.never
                || sig.anchors.as_slice()
                    != [super::super::Kept {
                        into: super::super::Held::Result,
                        from: super::super::KeptFrom::Region(0),
                        fields: vec![],
                    }]
            {
                return false;
            }
        } else if let RtOp::CloneLocator { row } = self {
            if sig.dest != Some(row)
                || sig.never
                || sig.anchors.as_slice()
                    != [super::super::Kept {
                        into: super::super::Held::Result,
                        from: super::super::KeptFrom::Region(0),
                        fields: vec![],
                    }]
                || hirsel_core_layout::writer::clone::clone_table(
                    &module.types,
                    recipes,
                    TypeRef(row.0),
                )
                .is_none()
            {
                return false;
            }
        } else if let RtOp::TextCopyIn { input, output } = self {
            let text = module
                .types
                .get(output.index())
                .filter(|row| {
                    matches!(row.repr, Repr::Own | Repr::Region | Repr::Scoped)
                        && row.finalizer.is_none()
                })
                .and_then(|row| row.fields(None))
                .is_some_and(|fields| {
                    matches!(fields, [field] if
                    matches!(&field.ty, FieldTy::Locator(t) if **t == FieldTy::Text)
                    || field.ty == FieldTy::Text)
                });
            if !text
                || !rows::text_bytes(module, input)
                || sig.dest != Some(output)
                || sig.anchors.as_slice()
                    != [super::super::Kept {
                        into: super::super::Held::Result,
                        from: super::super::KeptFrom::Region(0),
                        fields: vec![],
                    }]
                || sig.never
            {
                return false;
            }
        } else if sig.dest.is_some() || !sig.anchors.is_empty() || sig.never {
            return false;
        }
        let desc = self.descriptor();
        if sig.params.len() != desc.params.len() || sig.results.len() != desc.results.len() {
            return false;
        }
        let mut pack_sig: Option<SigId> = None;
        let mut zero_scalar: Option<Scalar> = None;
        for (actual, expected) in sig.params.iter().zip(&desc.params) {
            match (*actual, *expected) {
                (Param::Value(ty), RtParam::Value(rt_ty)) => {
                    if !check_rt_ty(module, recipes, ty, rt_ty, &mut pack_sig, &mut zero_scalar) {
                        return false;
                    }
                }
                (
                    Param::Address {
                        place: p1,
                        loan: l1,
                    },
                    RtParam::Address {
                        place: p2,
                        loan: l2,
                    },
                ) => {
                    if p1 != p2 || l1 != l2 {
                        return false;
                    }
                }
                (Param::Own(pt), RtParam::Own(ptr)) => {
                    if !check_rt_ty(
                        module,
                        recipes,
                        Ty::Ptr(pt),
                        RtTy::Ptr(ptr),
                        &mut pack_sig,
                        &mut zero_scalar,
                    ) {
                        return false;
                    }
                }
                (
                    Param::Borrow { pt, loan },
                    RtParam::Borrow {
                        ptr,
                        loan: expected,
                    },
                ) => {
                    if loan != expected
                        || !check_rt_ty(
                            module,
                            recipes,
                            Ty::Ptr(pt),
                            RtTy::Ptr(ptr),
                            &mut pack_sig,
                            &mut zero_scalar,
                        )
                    {
                        return false;
                    }
                }
                _ => return false,
            }
        }
        for (&actual, &expected) in sig.results.iter().zip(&desc.results) {
            let actual = match (actual, expected) {
                (Result_::Own(pt), RtTy::Ptr(_)) => Ty::Ptr(pt),
                (Result_::Value(t), RtTy::Scalar(_) | RtTy::Vector(_)) => t,
                _ => return false,
            };
            if !check_rt_ty(
                module,
                recipes,
                actual,
                expected,
                &mut pack_sig,
                &mut zero_scalar,
            ) {
                return false;
            }
        }
        true
    }
}

fn unify_sig(slot: &mut Option<SigId>, actual: SigId) -> bool {
    match *slot {
        None => {
            *slot = Some(actual);
            true
        }
        Some(prev) => prev == actual,
    }
}

fn check_rt_ty(
    module: &Module,
    recipes: &[hirsel_core_layout::RecipeRow],
    actual: Ty,
    expected: RtTy,
    pack_sig: &mut Option<SigId>,
    zero_scalar: &mut Option<Scalar>,
) -> bool {
    match (actual, expected) {
        (Ty::Scalar(a), RtTy::Scalar(b)) => a == b,
        (Ty::Vector(a), RtTy::Vector(b)) => a == b,
        (Ty::Ptr(pt_id), RtTy::Ptr(pred)) => {
            let Some(pt) = module.pointees.get(pt_id.index()) else {
                return false;
            };
            match pred {
                RtPtr::WriterOfSequence(row) => {
                    let Some(target) = hirsel_core_layout::writer::clone::locator_target(
                        &module.types,
                        TypeRef(row.0),
                    ) else {
                        return false;
                    };
                    matches!(target, FieldTy::SeqSpan(_) | FieldTy::IndexedSpan(_))
                        && matches!(pt, Pointee::Writer(elem) if elem == target)
                }
                RtPtr::WriterParent(callback) => {
                    let Some(child) = writer_callback(module, recipes, callback) else {
                        return false;
                    };
                    matches!(pt,Pointee::Writer(FieldTy::SeqSpan(e) | FieldTy::IndexedSpan(e)) if &**e == child.element)
                }
                RtPtr::WriterLeaf(s) => *pt == Pointee::Writer(FieldTy::Scalar(s)),
                RtPtr::WriterCompact(row) => {
                    *pt == Pointee::Writer(FieldTy::Inline(TypeRef(row.0)))
                }
                RtPtr::WriterPlainValue(input) => {
                    matches!(pt, Pointee::Writer(target)
                        if hirsel_core_layout::writer::encode::value_table(
                            &module.types,
                            recipes,
                            target,
                            TypeRef(input.0),
                        )
                        .is_some())
                }
                RtPtr::WriterText => *pt == Pointee::Writer(FieldTy::Text),
                RtPtr::WriterSequence(output) => {
                    rows::writer_lookup_result(module, recipes, output, pt)
                }
                RtPtr::Place(p) => *pt == Pointee::Place(p),
                RtPtr::SharedNode(item) => *pt == Pointee::Node(FieldTy::Shared(TypeRef(item.0))),
                RtPtr::LatestArcNode(arc_row) => latest_arc_target(module, arc_row)
                    .is_some_and(|inner| *pt == Pointee::Node(FieldTy::Arc(inner))),
                RtPtr::ResourceNode(item) => *pt == Pointee::Node(FieldTy::Inline(TypeRef(item.0))),
                RtPtr::Token(kind) => *pt == Pointee::Token(kind),
                RtPtr::ConnHandle => matches!(
                    pt,
                    Pointee::Token(TokenKind::Handle(Handle::Client | Handle::Inbox))
                ),
                RtPtr::SpawnFn { x, r, with_env } => {
                    use hirsel_core_layout::Carried;
                    let Pointee::Function(sig_id) = *pt else {
                        return false;
                    };
                    let Some(sig) = module.signatures.get(sig_id.index()) else {
                        return false;
                    };
                    let (Some(xr), Some(rr)) =
                        (module.types.get(x.index()), module.types.get(r.index()))
                    else {
                        return false;
                    };
                    if !sig.anchors.is_empty() || sig.never {
                        return false;
                    }
                    let (expected_results, expected_dest) = match rr.carried {
                        Carried::Address | Carried::Value(Ty::Vector(_)) => (vec![], Some(r)),
                        Carried::Value(t) => (vec![Result_::carried(t)], None),
                        Carried::Nothing => (vec![], None),
                    };
                    if sig.results != expected_results || sig.dest != expected_dest {
                        return false;
                    }
                    let rest = if with_env {
                        let Some(&Param::Borrow {
                            pt: env_pt,
                            loan: Loan::View,
                        }) = sig.params.first()
                        else {
                            return false;
                        };
                        if module.pointees.get(env_pt.index())
                            != Some(&Pointee::Token(TokenKind::Env))
                        {
                            return false;
                        }
                        &sig.params[1..]
                    } else {
                        &sig.params[..]
                    };
                    let expected_x = match xr.carried {
                        Carried::Address => vec![Param::Address {
                            place: PlaceTy::Declared(x),
                            loan: Loan::Take,
                        }],
                        Carried::Value(t @ Ty::Vector(_)) => vec![Param::Address {
                            place: PlaceTy::Value(t),
                            loan: Loan::Take,
                        }],
                        Carried::Value(t) => vec![Param::carried(t)],
                        Carried::Nothing => vec![],
                    };
                    rest == expected_x.as_slice()
                }
                RtPtr::StaticBytes => matches!(pt, Pointee::Static(_)),
                RtPtr::ByteStorage => matches!(
                    pt,
                    Pointee::Storage(FieldTy::Seq(inner)) if **inner == FieldTy::Scalar(Scalar::U8)
                ),
                RtPtr::PlainReadBytes => match pt {
                    Pointee::Static(_) => true,
                    Pointee::Storage(FieldTy::Seq(inner)) => **inner == FieldTy::Scalar(Scalar::U8),
                    Pointee::Place(place) => is_plain_place(module, *place),
                    _ => false,
                },
                RtPtr::PlainMut(min_bytes) => match *pt {
                    Pointee::Place(place) => {
                        plain_place_size(module, recipes, place).is_some_and(|sz| sz >= min_bytes)
                    }
                    _ => false,
                },
                RtPtr::ZeroBytesStorage => match pt {
                    Pointee::Storage(FieldTy::Seq(inner)) => {
                        let FieldTy::Scalar(s) = **inner else {
                            return false;
                        };
                        if matches!(s, Scalar::Bool | Scalar::Char | Scalar::F32 | Scalar::F64) {
                            return false;
                        }
                        match *zero_scalar {
                            None => {
                                *zero_scalar = Some(s);
                                true
                            }
                            Some(prev) => prev == s,
                        }
                    }
                    _ => false,
                },
                RtPtr::ZeroBytesElement => match *pt {
                    Pointee::Place(PlaceTy::Value(Ty::Scalar(s))) => {
                        if matches!(s, Scalar::Bool | Scalar::Char | Scalar::F32 | Scalar::F64) {
                            return false;
                        }
                        match *zero_scalar {
                            None => {
                                *zero_scalar = Some(s);
                                true
                            }
                            Some(prev) => prev == s,
                        }
                    }
                    _ => false,
                },
                RtPtr::ByteCarrier => match *pt {
                    Pointee::Place(PlaceTy::Declared(id)) => is_byte_carrier_row(module, id),
                    _ => false,
                },
                RtPtr::CarrierOfPlain
                | RtPtr::CarrierOfByteCarriers
                | RtPtr::CarrierOfSecrets
                | RtPtr::CarrierOfSockets
                | RtPtr::ExecRuleArgument => carriers::admits(module, pred, pt),
                RtPtr::FlowRecord => match *pt {
                    Pointee::Place(PlaceTy::Declared(id)) => is_flow_record(module, id),
                    _ => false,
                },
                RtPtr::CauseRow => match *pt {
                    Pointee::Place(PlaceTy::Declared(id)) => is_cause_row(module, id),
                    _ => false,
                },
                RtPtr::StaticStringsRow => match *pt {
                    Pointee::Place(PlaceTy::Declared(id)) => is_static_strings_row(module, id, 0),
                    _ => false,
                },
                RtPtr::PackDescriptor => match *pt {
                    Pointee::Descriptor(g) => unify_sig(pack_sig, g),
                    _ => false,
                },
                RtPtr::PackHandle => match *pt {
                    Pointee::Pack(g) => unify_sig(pack_sig, g),
                    _ => false,
                },
                RtPtr::PackSlot => match *pt {
                    Pointee::PackSlot(g) => unify_sig(pack_sig, g),
                    _ => false,
                },
                RtPtr::PackEntry => match *pt {
                    Pointee::PackEntry(g) => unify_sig(pack_sig, g),
                    _ => false,
                },
                RtPtr::OutPackHandle => match *pt {
                    Pointee::Place(PlaceTy::Value(Ty::Ptr(inner_pt))) => {
                        match module.pointees.get(inner_pt.index()) {
                            Some(Pointee::Pack(g)) => unify_sig(pack_sig, *g),
                            _ => false,
                        }
                    }
                    _ => false,
                },
            }
        }
        _ => false,
    }
}
