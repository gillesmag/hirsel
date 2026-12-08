use super::*;

/// Whether `target` is compact data a [`FieldTy::Locator`] may name.
fn locates(shapes: &[Row], target: &FieldTy) -> bool {
    match target {
        FieldTy::Text | FieldTy::FixedSpan(_) | FieldTy::SeqSpan(_) | FieldTy::IndexedSpan(_) => {
            true
        }
        FieldTy::Inline(c) => matches!(shapes[c.index()].repr, Repr::Compact(_)),
        _ => false,
    }
}

#[derive(Debug)]
pub(super) enum MeasureError {
    Field(&'static str),
    LogicalRange(u128),
    NativeRange(u128),
}
impl MeasureError {
    pub(super) fn at(self, shape: &Shape, field: &Field) -> LayoutError {
        match self {
            Self::Field(why) => err(shape, field, why),
            Self::LogicalRange(bytes) => LayoutError::LogicalRange {
                ty: shape.name.clone(),
                field: field.name.clone(),
                bytes,
            },
            Self::NativeRange(bytes) => LayoutError::NativeRange {
                ty: shape.name.clone(),
                field: field.name.clone(),
                bytes,
            },
        }
    }
}

pub(super) fn logical_size(
    shape: &Shape,
    rows: &[&[Field]],
    measured: &[Vec<(u64, u64, u64)>],
    variant: bool,
) -> Result<u64, LayoutError> {
    // charge-v1 (MEM-24): a variant is 8 plus its largest payload, however it is laid
    // out.
    let mut logical = 0;
    for (m, fields) in measured.iter().zip(rows) {
        let mut row_logical = if variant { 8u64 } else { 0 };
        for (&(_, _, bytes), f) in m.iter().zip(fields.iter()) {
            row_logical = row_logical.checked_add(bytes).ok_or_else(|| {
                MeasureError::LogicalRange(u128::from(row_logical) + u128::from(bytes)).at(shape, f)
            })?;
        }
        logical = logical.max(row_logical);
    }
    Ok(logical)
}

/// Native size, native alignment and logical size (MEM-24) of a field of type `ty`
/// in a fixed layout whose holder has representation `holder`, or why the holder
/// refuses it.
pub(super) fn measure<'r>(
    physical: PhysicalLayout,
    shapes: &[Row],
    holder: Repr,
    ty: &FieldTy,
    get: &dyn Fn(TypeRef) -> &'r Recipe,
) -> Result<(u64, u64, u64), MeasureError> {
    let pointer = physical.pointer_bytes();
    let stable = holder == Repr::Region;
    Ok(match ty {
        FieldTy::Scalar(s) => (s.size(), s.size(), s.size()),
        FieldTy::Vector(_) if stable => {
            return Err(MeasureError::Field("region data holds no vector (SEM-11)"));
        }
        FieldTy::Vector(v) => (v.size(), v.lane().size(), v.size()),
        FieldTy::Inline(t) => {
            let inner = &shapes[t.index()];
            if matches!(inner.repr, Repr::Compact(_)) {
                return Err(MeasureError::Field("a compact value lives only in a blob"));
            }
            if stable && inner.repr != Repr::Region && !get(*t).plain {
                return Err(MeasureError::Field(
                    "a region block holds only plain or region data",
                ));
            }
            if inner.repr == Repr::Resource {
                // A resource value is a pointer to its block, which carries the
                // cause cell and grant; it counts 8 in its holder (MEM-24).
                return Ok((pointer, pointer, 8));
            }
            let Layout::Fixed(l) = &get(*t).layout else {
                unreachable!("non-compact shapes have fixed layouts")
            };
            (l.size, l.align, get(*t).logical_size.expect("fixed"))
        }
        FieldTy::Array(e, n) => {
            if !array_element(shapes, e) {
                return Err(MeasureError::Field(
                    "an inline array holds plain or own values (SEM-9)",
                ));
            }
            let (size, align, logical) = measure(physical, shapes, holder, e, get)?;
            // OWN-2: a logical size past 2^64 - 1 is the rule's refusal; only a smaller
            // one the engine cannot lay out is a resource refusal (PROG-6).
            let logical = logical
                .checked_mul(*n)
                .ok_or_else(|| MeasureError::LogicalRange(u128::from(logical) * u128::from(*n)))?;
            let native = size
                .checked_mul(*n)
                .ok_or_else(|| MeasureError::NativeRange(u128::from(size) * u128::from(*n)))?;
            (native, align, logical)
        }
        FieldTy::RegionRef(t) if matches!(shapes[t.index()].repr, Repr::Compact(_)) => {
            return Err(MeasureError::Field(
                "a reference to compact data is a locator",
            ));
        }
        FieldTy::RegionRef(_) => (pointer, pointer, 16),
        FieldTy::Locator(target) if locates(shapes, target) => (16, 8, 16),
        FieldTy::Locator(_) => {
            return Err(MeasureError::Field(
                "a locator names compact data: Text, a span or a compact type",
            ));
        }
        FieldTy::Fn(_) | FieldTy::Descriptor(_) => (pointer, pointer, 8),
        FieldTy::ScopedFn(_) | FieldTy::Dest | FieldTy::Writer | FieldTy::Ptr(_)
            if holder != Repr::Scoped =>
        {
            return Err(MeasureError::Field(
                "views and scoped callables live only in scoped types",
            ));
        }
        FieldTy::ScopedFn(_) => (2 * pointer, pointer, 16),
        FieldTy::Dest | FieldTy::Writer | FieldTy::Ptr(_) => (pointer, pointer, 8),
        FieldTy::View(_) if holder != Repr::Scoped => {
            return Err(MeasureError::Field(
                "views and scoped callables live only in scoped types",
            ));
        }
        // A compact value has no native field form; its view is its locator. So a
        // template's `View[$i]` is right for every argument by substitution alone.
        FieldTy::View(t) => match **t {
            FieldTy::Inline(c) if matches!(shapes[c.index()].repr, Repr::Compact(_)) => (16, 8, 16),
            _ => measure(physical, shapes, Repr::Own, t, get)?,
        },
        FieldTy::Handle(Handle::Capability) => (8, 8, 8),
        _ if stable => {
            return Err(MeasureError::Field(
                "a region block holds only plain or region data",
            ));
        }
        FieldTy::Handle(Handle::Sender | Handle::Receiver) => (pointer, pointer, 24),
        FieldTy::Box(_)
        | FieldTy::Rc(_)
        | FieldTy::Arc(_)
        | FieldTy::Shared(_)
        | FieldTy::Code(_)
        | FieldTy::CodeSlot(_)
        | FieldTy::Handle(_) => (pointer, pointer, 8),
        FieldTy::Seq(_) | FieldTy::Columns(_) | FieldTy::Map(..) | FieldTy::FrozenBytes => {
            (SEQ_CARRIER, 8, 24)
        }
        FieldTy::OwnFn(_) => (2 * pointer, pointer, 16),
        FieldTy::Text
        | FieldTy::FixedSpan(_)
        | FieldTy::SeqSpan(_)
        | FieldTy::IndexedSpan(_)
        | FieldTy::Link(_) => {
            return Err(MeasureError::Field(
                "compact field types need a compact declaration",
            ));
        }
    })
}

/// SEM-9: an inline array's element is plain or own, never a resource or scoped.
fn array_element(shapes: &[Row], ty: &FieldTy) -> bool {
    match ty {
        FieldTy::Inline(t) => matches!(shapes[t.index()].repr, Repr::Own | Repr::Region),
        FieldTy::Array(e, _) => array_element(shapes, e),
        FieldTy::Handle(Handle::Capability | Handle::Causes) => true,
        FieldTy::ScopedFn(_)
        | FieldTy::Dest
        | FieldTy::Writer
        | FieldTy::Ptr(_)
        | FieldTy::View(_)
        | FieldTy::Code(_)
        | FieldTy::CodeSlot(_)
        | FieldTy::Handle(_) => false,
        _ => true,
    }
}
