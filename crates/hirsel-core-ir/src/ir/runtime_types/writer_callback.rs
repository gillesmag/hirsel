use super::*;
use crate::{Held, Kept, KeptFrom};
use hirsel_core_layout::{Encoding, Layout, RecipeRow};

pub struct WriterCallback<'a> {
    pub element: &'a FieldTy,
    pub signature: SigId,
    pub tag: u64,
    pub receipt: u64,
    pub size: u64,
}

pub fn writer_callback<'a>(
    module: &'a Module,
    recipes: &[RecipeRow],
    callback: TypeId,
) -> Option<WriterCallback<'a>> {
    let g = scoped_writer_signature(module, callback)?;
    let sig = module.signatures.get(g.index())?;
    let [
        Param::Borrow {
            pt: env,
            loan: Loan::View,
        },
        Param::Own(writer),
        Param::Borrow {
            pt: region,
            loan: Loan::View,
        },
    ] = sig.params.as_slice()
    else {
        return None;
    };
    if module.pointees.get(env.index())? != &Pointee::Token(TokenKind::Env)
        || module.pointees.get(region.index())? != &Pointee::Token(TokenKind::Region)
        || sig.anchors.as_slice()
            != [Kept {
                into: Held::Input(1),
                from: KeptFrom::Region(2),
                fields: vec![],
            }]
        || !sig.results.is_empty()
        || sig.never
    {
        return None;
    }
    let Pointee::Writer(element) = module.pointees.get(writer.index())? else {
        return None;
    };
    let dest = sig.dest?;
    let row = module.types.get(dest.index())?;
    if row.repr != Repr::Own || row.finalizer.is_some() {
        return None;
    }
    let ShapeBody::Variant(cases) = &row.body else {
        return None;
    };
    let [ok, error] = cases.as_slice() else {
        return None;
    };
    let [child] = ok.fields.as_slice() else {
        return None;
    };
    if !matches!(&child.ty,FieldTy::Array(e,2) if **e == FieldTy::Scalar(Scalar::U64)) {
        return None;
    }
    let [error] = error.fields.as_slice() else {
        return None;
    };
    let FieldTy::Inline(error) = error.ty else {
        return None;
    };
    let error = module.types.get(error.index())?;
    if error.finalizer.is_some()
        || !matches!(&error.body,ShapeBody::Variant(cs) if cs.len()==1 && cs[0].fields.is_empty())
    {
        return None;
    }
    let Layout::Fixed(layout) = &recipes.get(dest.index())?.layout else {
        return None;
    };
    let tag = layout.tag?;
    let receipt = *layout.offsets.first()?.first()?;
    if tag.encoding != Encoding::Direct
        || tag.width != 1
        || layout.size > 32
        || receipt.checked_add(16)? > layout.size
        || tag.offset >= layout.size
    {
        return None;
    }
    Some(WriterCallback {
        element,
        signature: g,
        tag: tag.offset,
        receipt,
        size: layout.size,
    })
}

impl WriterCallback<'_> {
    pub fn plan(&self) -> u64 {
        let header = match self.element {
            FieldTy::Text => 1,
            FieldTy::SeqSpan(_) | FieldTy::IndexedSpan(_) => 2,
            _ => 0,
        };
        header | self.tag << 8 | self.receipt << 16
    }
}

fn scoped_writer_signature(module: &Module, callback: TypeId) -> Option<SigId> {
    let closure = module.types.get(callback.index())?;
    if closure.repr != Repr::Scoped || closure.finalizer.is_some() {
        return None;
    }
    let [field] = closure.fields(None)? else {
        return None;
    };
    let FieldTy::ScopedFn(g) = field.ty else {
        return None;
    };
    Some(SigId(g.0))
}

impl crate::CallSite {
    pub fn indirect_signature(&self, module: &Module) -> Option<SigId> {
        match self.callee {
            crate::Callee::Indirect(_) | crate::Callee::Closure(_) => Some(self.signature),
            crate::Callee::Runtime(
                RtOp::WriterAppend { callback }
                | RtOp::WriterField { callback, .. }
                | RtOp::BuildStream { callback, .. },
            ) => scoped_writer_signature(module, callback),
            _ => None,
        }
    }
}

pub struct WriterBuild {
    pub callback: u64,
    pub result: u64,
    pub signature: SigId,
}

pub fn writer_build(
    module: &Module,
    recipes: &[RecipeRow],
    callback: TypeId,
    output: TypeId,
) -> Option<WriterBuild> {
    let child = writer_callback(module, recipes, callback)?;
    let width = match child.element {
        FieldTy::Inline(t) => match module.types.get(t.index())?.repr {
            Repr::Compact(width) => width.bytes(),
            _ => return None,
        },
        FieldTy::Text | FieldTy::SeqSpan(_) | FieldTy::IndexedSpan(_) => 8,
        _ => return None,
    };
    let shape = module.types.get(output.index())?;
    if !matches!(shape.repr, Repr::Own | Repr::Scoped) || shape.finalizer.is_some() {
        return None;
    }
    let ShapeBody::Variant(cases) = &shape.body else {
        return None;
    };
    let [ok, error] = cases.as_slice() else {
        return None;
    };
    let [builder] = ok.fields.as_slice() else {
        return None;
    };
    let FieldTy::Inline(b) = builder.ty else {
        return None;
    };
    let b = module.types.get(b.index())?;
    if b.repr != Repr::Scoped
        || b.finalizer.is_some()
        || !matches!(b.fields(None)?,[f] if matches!(&f.ty,FieldTy::SealedBuilder(t) if t.as_ref() == child.element))
    {
        return None;
    }
    let child_result = module
        .types
        .get(module.signatures[child.signature.index()].dest?.index())?;
    if error.fields.len() != 1 || error.fields[0].ty != child_result.fields(Some(1))?.first()?.ty {
        return None;
    }
    let Layout::Fixed(layout) = &recipes.get(output.index())?.layout else {
        return None;
    };
    let tag = layout.tag?;
    let payload = *layout.offsets.first()?.first()?;
    if tag.encoding != Encoding::Direct
        || tag.width != 1
        || tag.offset >= 256
        || payload >= 256
        || payload.checked_add(64)? > layout.size
    {
        return None;
    }
    Some(WriterBuild {
        callback: child.plan(),
        result: width | tag.offset << 8 | payload << 16,
        signature: child.signature,
    })
}
