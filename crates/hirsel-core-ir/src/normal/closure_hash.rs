//! Hash a borrowed projection in closure order.
use super::*;

impl Module {
    /// Hash the ABI closure of a built row without constructing its owned rows and signatures.
    pub fn abi_closure_hash(&self, ty: TypeId) -> ContentHash {
        metered_closure_hash(
            self,
            ty,
            ClosureKind::Abi,
            // unbounded-ok: this hashes rows already built or admitted into the module.
            &crate::decode::DecodeBudget::built().debit(),
        )
        .expect("a walk over a built module is never refused")
    }
}

/// The hash of row `ty`'s closure, its working set charged only while it is live.
pub(super) fn metered_closure_hash(
    module: &Module,
    ty: TypeId,
    kind: ClosureKind,
    budget: &Debit<'_>,
) -> DecodeResult<ContentHash> {
    let meter = PlanMeter::new(budget);
    let numbering = crate::ir::ClosureOrder::build(module, ty, kind, &meter.work)?;
    let map = |t| Some(numbering.number(t));
    let sig_map = |s| Some(numbering.sig_number(s));
    let pt_map = |p| Some(numbering.pt_number(p));
    let empty = Module::default();
    let mut order = ModuleOrder::metered(&empty, Some(&meter));
    let mut out = Write::module(&mut order);
    out.closure = true;
    out.type_map = Some(&map);
    out.sig_map = Some(&sig_map);
    out.pt_map = Some(&pt_map);
    out.count(numbering.rows.len());
    for (&id, &row_kind) in numbering.rows.iter().zip(&numbering.kinds) {
        meter.work.check()?;
        let shape = &module.types[id.index()];
        wire::shape::write_closure_shape(shape, [None; 4], &mut out);
        wire::shape::write_closure_hooks(module, row_kind.hooks(shape), &mut out);
    }
    out.count(numbering.signatures.len());
    for &sig_id in &numbering.signatures {
        meter.work.check()?;
        module.signatures[sig_id.index()].write(&mut out);
    }
    out.count(numbering.pointees.len());
    for &pt_id in &numbering.pointees {
        meter.work.check()?;
        module.pointees[pt_id.index()].write(&mut out);
    }
    let hash = ContentHash::of_parts(crate::static_data::SCALAR_CLOSURE_DOMAIN, [&out.bytes[..]]);
    meter.settle()?;
    Ok(hash)
}
