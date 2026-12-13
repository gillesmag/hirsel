use super::*;

pub(super) fn check(c: &mut Ctx, to: AddressId, kind: CarrierKind) -> R {
    use hirsel_core_layout::FieldTy as F;
    c.writes(to)?;
    c.place(to)?;
    let walked = places::unwrap(c.m, c.ats[to.index()].at.clone());
    let places::At::Field(to_ft) = walked else {
        return Err(format!("a{}: carrier target is not a carrier place", to.0));
    };
    need(
        matches!(to_ft, F::Seq(_) | F::Columns(_) | F::Map(..))
            || matches!(kind, CarrierKind::StaticLocator { .. })
                && places::At::Field(to_ft.clone()).is_locator(),
        || format!("a{}: carrier target is not a carrier place", to.0),
    )?;
    if c.ats[to.index()].carrier(c.m) == Some(places::CarrierAccess::Buffer) {
        need(
            matches!(kind, CarrierKind::Empty | CarrierKind::Block { .. }),
            || {
                format!(
                    "a{}: a region buffer requires a region block or an empty install",
                    to.0
                )
            },
        )?;
    }
    match kind {
        CarrierKind::Empty => Ok(()),
        CarrierKind::StaticLocator { .. } => Ok(()),
        CarrierKind::MapStrongEmpty => need(matches!(to_ft, F::Map(..)), || {
            format!("a{}: carrier map_strong_empty requires a map target", to.0)
        }),
        CarrierKind::Block {
            block,
            len,
            capacity,
        } => {
            c.is(len, Ty::Scalar(Scalar::U64))?;
            c.is(capacity, Ty::Scalar(Scalar::U64))?;
            need(*c.ptr_pointee(block)? == Pointee::Storage(to_ft), || {
                format!(
                    "v{}: carrier block pointee does not match target a{}",
                    block.0, to.0
                )
            })
        }
        CarrierKind::Slice { from, lo, hi } => {
            c.place(from)?;
            c.is(lo, Ty::Scalar(Scalar::U64))?;
            c.is(hi, Ty::Scalar(Scalar::U64))?;
            let F::Seq(elem) = to_ft else {
                return Err(format!("a{}: carrier slice requires a seq target", to.0));
            };
            let from_walked = places::unwrap(c.m, c.ats[from.index()].at.clone());
            need(
                matches!(
                    &from_walked,
                    places::At::Field(F::Seq(fe)) if *fe == elem
                ) || matches!(&from_walked, places::At::Array(fe, _) if *fe == *elem),
                || {
                    format!(
                        "a{}: carrier slice source does not match target element type",
                        from.0
                    )
                },
            )
        }
        CarrierKind::Column { from, field } => {
            c.place(from)?;
            let F::Seq(elem) = to_ft else {
                return Err(format!("a{}: carrier column requires a seq target", to.0));
            };
            let from_walked = places::unwrap(c.m, c.ats[from.index()].at.clone());
            let places::At::Field(F::Columns(col_box)) = from_walked else {
                return Err(format!(
                    "a{}: carrier column source is not a columns place",
                    from.0
                ));
            };
            let cols = hirsel_core_layout::columns(&c.m.types, &col_box);
            let col_ty = cols
                .get(field as usize)
                .ok_or_else(|| format!("a{}: column field {field} out of range", from.0))?;
            need(**col_ty == *elem, || {
                format!(
                    "a{}: carrier column field {field} type does not match target",
                    from.0
                )
            })
        }
        CarrierKind::Static { data, len } => {
            let F::Seq(elem) = to_ft else {
                return Err(format!("a{}: carrier static requires a seq target", to.0));
            };
            let bytes =
                c.m.statics
                    .get(data.index())
                    .and_then(Static::literal_bytes)
                    .ok_or_else(|| format!("d{}: carrier static requires literal bytes", data.0))?;
            let stride = hirsel_core_layout::field_size(&c.m.types, c.recipes, &elem).0;
            need(
                len.checked_mul(stride)
                    .is_some_and(|n| n <= bytes.len() as u64),
                || {
                    format!(
                        "a{}: carrier static length exceeds static d{}",
                        to.0, data.0
                    )
                },
            )
        }
        CarrierKind::StaticComputed { data } => {
            need(
                matches!(to_ft, F::Seq(ref e) if **e == F::Scalar(Scalar::U8)),
                || format!("a{}: carrier static_computed requires seq u8", to.0),
            )?;
            let valid_static = match c.m.statics.get(data.index()) {
                Some(Static::Computed { .. }) => true,
                Some(Static::Bytes { align: 8, bytes }) if bytes.len() >= 8 => {
                    let len = u64::from_le_bytes(bytes[..8].try_into().unwrap());
                    len.checked_add(8) == Some(bytes.len() as u64)
                }
                _ => false,
            };
            need(valid_static, || {
                format!(
                    "d{}: carrier static_computed requires computed static",
                    data.0
                )
            })
        }
        CarrierKind::DescriptorIdentity { descriptor }
        | CarrierKind::DescriptorRevision { descriptor } => {
            need(
                matches!(to_ft, F::Seq(ref e) if **e == F::Scalar(Scalar::U8)),
                || format!("a{}: carrier descriptor requires seq u8", to.0),
            )?;
            need(
                matches!(c.ptr_pointee(descriptor)?, Pointee::Descriptor(_)),
                || {
                    format!(
                        "v{}: carrier descriptor requires a descriptor pointer",
                        descriptor.0
                    )
                },
            )
        }
        CarrierKind::Frame {
            storage,
            len,
            capacity,
        } => {
            c.place(storage)?;
            c.is(len, Ty::Scalar(Scalar::U64))?;
            c.is(capacity, Ty::Scalar(Scalar::U64))?;
            need(matches!(to_ft, F::Seq(_)), || {
                format!("a{}: carrier frame requires a seq target", to.0)
            })
        }
        CarrierKind::MapGroups { from } => {
            c.place(from)?;
            need(
                matches!(to_ft, F::Seq(ref e) if **e == F::Scalar(Scalar::U8)),
                || format!("a{}: carrier map_groups requires seq u8", to.0),
            )?;
            let from_walked = places::unwrap(c.m, c.ats[from.index()].at.clone());
            need(matches!(from_walked, places::At::Field(F::Map(..))), || {
                format!("a{}: carrier map_groups source is not a map place", from.0)
            })
        }
        CarrierKind::LocatorWindow { from } => {
            c.place(from)?;
            need(
                places::unwrap(c.m, c.ats[from.index()].at.clone()).is_locator(),
                || format!("a{}: locator_window requires a compact locator", from.0),
            )?;
            need(
                c.ats[to.index()].carrier(c.m) == Some(places::CarrierAccess::View)
                    && matches!(to_ft, F::Seq(ref e) if **e == F::Scalar(Scalar::U8)),
                || {
                    format!(
                        "a{}: locator_window destination must be a read-only byte view",
                        to.0
                    )
                },
            )
        }
        CarrierKind::FrozenView { from } => {
            c.place(from)?;
            need(
                matches!(to_ft, F::Seq(ref e) if **e == F::Scalar(Scalar::U8)),
                || format!("a{}: carrier frozen_view requires seq u8", to.0),
            )?;
            let from_walked = places::unwrap(c.m, c.ats[from.index()].at.clone());
            need(
                matches!(from_walked, places::At::Field(F::FrozenBytes)),
                || {
                    format!(
                        "a{}: carrier frozen_view source is not a frozen_bytes place",
                        from.0
                    )
                },
            )
        }
    }
}
