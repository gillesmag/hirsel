use super::*;

/// A `descriptor`: a defined pointer to a function's static descriptor, whose
/// identity is a literal static, and spawn rows that are types of the module.
pub(super) fn descriptor_ref(c: &mut Ctx, inst: &Inst) -> R {
    let Inst::DescriptorRef {
        result,
        function,
        identity,
        spawn,
    } = *inst
    else {
        unreachable!("a descriptor")
    };
    c.def(result)?;
    need(
        spawn.is_none_or(|s| s.x.index().max(s.r.index()) < c.m.types.len()),
        || "unknown type".into(),
    )?;
    let sig =
        c.m.functions
            .get(function.index())
            .map(|f| f.signature)
            .ok_or_else(|| "bad descriptor reference".to_string())?;
    let pt_ok = match c.ty(result)? {
        Ty::Ptr(pt) => c.m.pointees.get(pt.index()) == Some(&Pointee::Descriptor(sig)),
        _ => false,
    };
    need(
        c.m.statics
            .get(identity.index())
            .and_then(Static::literal_bytes)
            .is_some()
            && pt_ok,
        || "bad descriptor reference".into(),
    )
}
