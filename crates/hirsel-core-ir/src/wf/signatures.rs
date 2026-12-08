use super::*;
use hirsel_core_layout::{FieldTy, PtRef, RefVisit, Repr, SigRef, TypeRef};

pub(super) fn check_signatures(
    m: &Module,
    scratch: &Debit<'_>,
    specialized: bool,
) -> Result<(), Error> {
    scratch.allocation::<(&Pointee, usize)>(m.pointees.len().saturating_mul(2))?;
    let mut seen_pts = std::collections::HashMap::new();
    for (i, pt) in m.pointees.iter().enumerate() {
        scratch.check()?;
        if let Some(first) = seen_pts.insert(pt, i) {
            return Err(Error::Invalid(format!(
                "duplicate pointee rows: p{first}/p{i}"
            )));
        }
        match pt {
            Pointee::Place(PlaceTy::Declared(t)) => {
                need(t.index() < m.types.len(), || format!("p{i}: unknown type"))
                    .map_err(Error::Invalid)?;
            }
            Pointee::Place(PlaceTy::Value(Ty::Ptr(p))) => {
                need(p.index() < m.pointees.len(), || {
                    format!("p{i}: unknown pointee")
                })
                .map_err(Error::Invalid)?;
            }
            Pointee::Place(PlaceTy::Value(_)) | Pointee::Token(_) => {}
            Pointee::Node(f) => {
                let valid_node = match f {
                    FieldTy::Box(t) | FieldTy::Rc(t) | FieldTy::Arc(t) | FieldTy::Shared(t) => {
                        t.index() < m.types.len()
                    }
                    FieldTy::Inline(t) => m
                        .types
                        .get(t.index())
                        .is_some_and(|r| matches!(r.repr, Repr::Resource | Repr::Region)),
                    _ => false,
                };
                need(valid_node, || {
                    format!("p{i}: invalid node pointee edge {f:?}")
                })
                .map_err(Error::Invalid)?;
            }
            Pointee::Env(t) => {
                need(t.index() < m.types.len(), || {
                    format!("p{i}: unknown env type")
                })
                .map_err(Error::Invalid)?;
            }
            Pointee::Storage(f) => {
                need(
                    matches!(f, FieldTy::Seq(_) | FieldTy::Columns(_) | FieldTy::Map(..)),
                    || format!("p{i}: invalid storage pointee form {f:?}"),
                )
                .map_err(Error::Invalid)?;
                field_wf(&m.types, m.signatures.len(), &m.pointees, false, f, scratch)?;
            }
            Pointee::Static(d) => {
                need(d.index() < m.statics.len(), || {
                    format!("p{i}: unknown static")
                })
                .map_err(Error::Invalid)?;
            }
            Pointee::Function(g)
            | Pointee::Descriptor(g)
            | Pointee::Pack(g)
            | Pointee::PackSlot(g)
            | Pointee::PackEntry(g) => {
                need(g.index() < m.signatures.len(), || {
                    format!("p{i}: unknown signature")
                })
                .map_err(Error::Invalid)?;
            }
        }
    }

    // `Pointee::Static` is body-local (§3.7): it may appear only in a `Callee::Runtime`
    // call-site signature (for `StaticString`, `StaticFrozen`, `CodeLoad`, `PlainReadBytes`,
    // etc.), never in a function signature, row field, pointee, non-runtime call, or unused row.
    let mut rt_only_sig = Vec::new();
    scratch.reserve(&mut rt_only_sig, m.signatures.len())?;
    rt_only_sig.resize(m.signatures.len(), 0u8); // bit 0 = used by runtime call, bit 1 = used elsewhere
    for f in &m.functions {
        if let Some(slot) = rt_only_sig.get_mut(f.signature.index()) {
            *slot |= 2;
        }
        if let Some(body) = &f.body {
            for call in &body.calls {
                if let Some(slot) = rt_only_sig.get_mut(call.signature.index()) {
                    if matches!(call.callee, Callee::Runtime(_)) {
                        *slot |= 1;
                    } else {
                        *slot |= 2;
                    }
                }
            }
        }
    }
    {
        struct MarkNonRuntime<'a>(&'a mut [u8]);
        impl RefVisit for MarkNonRuntime<'_> {
            fn ty(&mut self, _: TypeRef) {}
            fn pointee(&mut self, _: PtRef) {}
            fn sig(&mut self, s: SigRef) {
                if let Some(slot) = self.0.get_mut(s.index()) {
                    *slot |= 2;
                }
            }
        }
        let mut mark = MarkNonRuntime(&mut rt_only_sig);
        for t in &m.types {
            t.for_each_ref(&mut mark);
        }
        for pt in &m.pointees {
            pt.for_each_ref(&mut mark);
        }
    }

    scratch.allocation::<(&Signature, usize)>(m.signatures.len().saturating_mul(2))?;
    let mut seen_sigs = std::collections::HashMap::new();
    for (i, s) in m.signatures.iter().enumerate() {
        scratch.check()?;
        if let Some(first) = seen_sigs.insert(s, i) {
            return Err(Error::Invalid(format!(
                "duplicate signature rows: g{first}/g{i}"
            )));
        }
        let allow_static = rt_only_sig[i] == 1;
        let check_pt = |p: PtId| -> Result<(), Error> {
            let pt = m
                .pointees
                .get(p.index())
                .ok_or_else(|| Error::Invalid(format!("g{i}: unknown pointee p{}", p.0)))?;
            need(allow_static || !pt.is_static(), || {
                format!(
                    "g{i}: static pointee p{} is not allowed in a signature",
                    p.0
                )
            })
            .map_err(Error::Invalid)
        };
        for p in &s.params {
            match *p {
                Param::Address {
                    place: PlaceTy::Declared(ty),
                    ..
                } => need(ty.index() < m.types.len(), || format!("g{i}: unknown type"))
                    .map_err(Error::Invalid)?,
                Param::Address {
                    place: PlaceTy::Value(Ty::Ptr(pt)),
                    ..
                }
                | Param::Value(Ty::Ptr(pt)) => check_pt(pt)?,
                Param::Address { .. } | Param::Value(_) => {}
            }
        }
        for &r in &s.results {
            if let Ty::Ptr(pt) = r {
                check_pt(pt)?;
            }
        }
        if let Some(t) = s.dest {
            need(t.index() < m.types.len(), || format!("g{i}: unknown type"))
                .map_err(Error::Invalid)?;
        }
        need(
            !s.never || (s.results.is_empty() && s.dest.is_none()),
            || format!("g{i}: a never signature has results"),
        )
        .map_err(Error::Invalid)?;
        own::anchors(s, specialized).map_err(|e| Error::Invalid(format!("g{i}: {e}")))?;
    }

    // Refuse any cycle among signature and pointee rows that does not cross a type row (§3.7).
    let sig_count = m.signatures.len();
    let total = sig_count + m.pointees.len();
    if total == 0 {
        return Ok(());
    }
    let mut color = Vec::new();
    scratch.reserve(&mut color, total)?;
    color.resize(total, 0u8); // 0 = unvisited, 1 = visiting, 2 = done
    let mut stack: Vec<(usize, bool)> = Vec::new();
    let mut edges: Vec<usize> = Vec::new();
    for start in 0..total {
        if color[start] != 0 {
            continue;
        }
        scratch.reserve(&mut stack, 1)?;
        stack.push((start, false));
        while let Some((node, exiting)) = stack.pop() {
            scratch.check()?;
            if exiting {
                color[node] = 2;
                continue;
            }
            if color[node] == 2 {
                continue;
            }
            color[node] = 1;
            scratch.reserve(&mut stack, 1)?;
            stack.push((node, true));
            edges.clear();
            if node < sig_count {
                let s = &m.signatures[node];
                for p in &s.params {
                    if let Param::Value(Ty::Ptr(pt))
                    | Param::Address {
                        place: PlaceTy::Value(Ty::Ptr(pt)),
                        ..
                    } = *p
                    {
                        edges.push(sig_count + pt.index());
                    }
                }
                for &r in &s.results {
                    if let Ty::Ptr(pt) = r {
                        edges.push(sig_count + pt.index());
                    }
                }
            } else {
                struct EdgeVisit<'a> {
                    sig_count: usize,
                    edges: &'a mut Vec<usize>,
                }
                impl RefVisit for EdgeVisit<'_> {
                    fn ty(&mut self, _: TypeRef) {}
                    fn sig(&mut self, s: SigRef) {
                        self.edges.push(s.index());
                    }
                    fn pointee(&mut self, p: PtRef) {
                        self.edges.push(self.sig_count + p.index());
                    }
                }
                let mut visit = EdgeVisit {
                    sig_count,
                    edges: &mut edges,
                };
                m.pointees[node - sig_count].for_each_ref(&mut visit);
            }
            for &next in &edges {
                if color[next] == 1 {
                    return Err(Error::Invalid(
                        "cycle in signature and pointee tables".into(),
                    ));
                }
                if color[next] == 0 {
                    scratch.reserve(&mut stack, 1)?;
                    stack.push((next, false));
                }
            }
        }
    }
    Ok(())
}
