//! PACK-14/16 closed-type witnesses and frontend checking for `core.code`.
//! PACK-16 source edges supplement the native type closure, which erases callable fields.
use super::*;
use crate::TypeDecl;
use crate::identity::closed_type_text;
use hirsel_core_ids::ContentHash;
use std::collections::BTreeMap;

#[cfg(test)]
#[path = "pack_witness_tests.rs"]
mod tests;

fn count(bytes: &mut Vec<u8>, n: usize) -> Option<()> {
    bytes.extend_from_slice(&u32::try_from(n).ok()?.to_le_bytes());
    Some(())
}

fn text(bytes: &mut Vec<u8>, s: &str) -> Option<()> {
    count(bytes, s.len())?;
    bytes.extend_from_slice(s.as_bytes());
    Some(())
}

/// Only stored values cross in the result place or through a mutable loan.
/// A Code or CodeSlot owns its backing. Its signature is not a stored callback.
pub(super) fn pack_outputs_admitted(
    p: &Program,
    t: &mut impl TyRead,
    entry: TyId,
    parameter_admitted: impl Fn(u32) -> bool,
) -> bool {
    let TyKind::Fn(params, result, ..) = t.kind(entry) else {
        return true; // PACK-14 diagnoses the entry type.
    };
    let mut pending = vec![*result];
    pending.extend(
        params
            .iter()
            .filter(|(mode, _)| *mode == Mode::Mut)
            .map(|&(_, ty)| ty),
    );
    let mut visited = HashSet::default();
    while let Some(ty) = pending.pop() {
        if !visited.insert(ty) {
            continue;
        }
        match t.kind(ty).clone() {
            TyKind::Fn(..) | TyKind::Hole => return false,
            TyKind::Param(i) if !parameter_admitted(i) => return false,
            TyKind::Tuple(parts) => pending.extend(parts),
            TyKind::Anchored(inner, _) | TyKind::View(inner) => pending.push(inner),
            TyKind::Array(inner, n) if n != 0 => pending.push(inner),
            TyKind::Adt(id, args) => {
                let decl = &p.decls[id.index()];
                if decl.summary.cycle || decl.role == Some(Role::StaticFn) {
                    return false;
                }
                if !decl.pack_callable_carrier() {
                    pending.extend(decl.all_fields().map(|field| subst(t, field.ty, &args)));
                    if decl.role.is_some() {
                        pending.extend(args);
                    }
                }
            }
            TyKind::Error
            | TyKind::Never
            | TyKind::Unit
            | TyKind::Scalar(_)
            | TyKind::Vector(_)
            | TyKind::Region(_)
            | TyKind::Param(_)
            | TyKind::Array(_, _) => {}
        }
    }
    true
}

/// Why a callable or value type cannot produce a PACK-14/16 closed witness.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct PackWitnessError {
    /// Closed PROG-9 spelling (or declaration path) of the failing or enclosing type, when known.
    pub ty: Option<String>,
    pub reason: PackWitnessReason,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum PackWitnessReason {
    NotPlainCallable,
    UnresolvedOrErrorType,
    OpenTypeParameter,
    InferredTypeHole,
    NonHeaderRegion,
    NoNativeLayout,
    NoAbiRepresentation,
    GraphEncodingOverflow,
}

impl std::fmt::Display for PackWitnessError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let detail = match self.reason {
            PackWitnessReason::NotPlainCallable => "is not a plain function",
            PackWitnessReason::UnresolvedOrErrorType => "contains an unresolved or erroneous type",
            PackWitnessReason::OpenTypeParameter => "contains an open type parameter",
            PackWitnessReason::InferredTypeHole => "contains an inferred type hole",
            PackWitnessReason::NonHeaderRegion => "contains a non-header region",
            PackWitnessReason::NoNativeLayout => "has no compiled native layout",
            PackWitnessReason::NoAbiRepresentation => "has no compiled ABI representation",
            PackWitnessReason::GraphEncodingOverflow => "exceeds the witness graph encoding limit",
        };
        match &self.ty {
            Some(ty) => write!(f, "`{ty}` {detail}"),
            None if self.reason == PackWitnessReason::NotPlainCallable => {
                write!(f, "callable {detail}")
            }
            None => write!(f, "signature {detail}"),
        }
    }
}

impl std::error::Error for PackWitnessError {}

fn non_closed_reason(
    decls: &crate::Rows<TypeDecl>,
    types: &impl TyRead,
    ty: TyId,
) -> PackWitnessReason {
    match types.kind(ty) {
        TyKind::Error => PackWitnessReason::UnresolvedOrErrorType,
        TyKind::Param(_) => PackWitnessReason::OpenTypeParameter,
        TyKind::Hole => PackWitnessReason::InferredTypeHole,
        TyKind::Region(_) => PackWitnessReason::NonHeaderRegion,
        TyKind::Adt(_, args) | TyKind::Tuple(args) => args
            .iter()
            .find_map(|&arg| {
                closed_type_text(decls, types, arg)
                    .is_none()
                    .then(|| non_closed_reason(decls, types, arg))
            })
            .unwrap_or(PackWitnessReason::UnresolvedOrErrorType),
        TyKind::Array(inner, _) | TyKind::View(inner) => non_closed_reason(decls, types, *inner),
        TyKind::Anchored(inner, region) => {
            if closed_type_text(decls, types, *inner).is_none() {
                non_closed_reason(decls, types, *inner)
            } else {
                non_closed_reason(decls, types, *region)
            }
        }
        TyKind::Fn(params, result, ..) => params
            .iter()
            .map(|&(_, ty)| ty)
            .chain(std::iter::once(*result))
            .find_map(|part| {
                closed_type_text(decls, types, part)
                    .is_none()
                    .then(|| non_closed_reason(decls, types, part))
            })
            .unwrap_or(PackWitnessReason::UnresolvedOrErrorType),
        TyKind::Unit | TyKind::Scalar(_) | TyKind::Never | TyKind::Vector(_) => {
            PackWitnessReason::UnresolvedOrErrorType
        }
    }
}

fn fallback_type_name(
    decls: &crate::Rows<TypeDecl>,
    types: &impl TyRead,
    ty: TyId,
) -> Option<String> {
    match types.kind(ty) {
        TyKind::Adt(id, _) => Some(decls[id.index()].path.to_string()),
        TyKind::Anchored(inner, _) | TyKind::View(inner) => {
            fallback_type_name(decls, types, *inner)
        }
        _ => None,
    }
}

pub(super) fn non_closed_error(
    decls: &crate::Rows<TypeDecl>,
    types: &impl TyRead,
    enclosing: Option<&str>,
    ty: TyId,
) -> PackWitnessError {
    PackWitnessError {
        ty: enclosing
            .map(str::to_owned)
            .or_else(|| fallback_type_name(decls, types, ty)),
        reason: non_closed_reason(decls, types, ty),
    }
}

fn needs_node_native_hash(program: &Program, types: &impl TyRead, ty: TyId) -> bool {
    !matches!(
        types.kind(ty),
        TyKind::Fn(.., Callable::Plain)
            | TyKind::View(_)
            | TyKind::Region(_)
            | TyKind::Anchored(..)
    ) && !matches!(
        types.kind(ty),
        TyKind::Adt(d, _) if program.decls[d.index()].role == Some(Role::Region)
    )
}

impl Emitter {
    fn pack_native_hash(
        &mut self,
        p: &Program,
        t: &mut impl TyRead,
        ty: TyId,
    ) -> Option<ContentHash> {
        match t.kind(ty) {
            TyKind::View(inner) | TyKind::Anchored(inner, _) => {
                let inner = *inner;
                self.pack_native_hash(p, t, inner)
            }
            TyKind::Scalar(s) => Some(ContentHash::of_parts(
                hirsel_core_ir::static_data::SCALAR_CLOSURE_DOMAIN,
                [s.name().as_bytes()],
            )),
            TyKind::Unit => Some(ContentHash::of_parts(
                hirsel_core_ir::static_data::SCALAR_CLOSURE_DOMAIN,
                [b"()".as_slice()],
            )),
            TyKind::Adt(d, _) if p.decls[d.index()].role == Some(Role::Region) => {
                Some(ContentHash::of_parts(
                    hirsel_core_ir::static_data::SCALAR_CLOSURE_DOMAIN,
                    [b"core@1/core/Region".as_slice()],
                ))
            }
            _ => {
                let row = self.type_row(p, t, ty)?;
                Some(self.module.abi_closure_hash(row))
            }
        }
    }

    pub fn held_type_hash(
        &mut self,
        program: &Program,
        types: &mut impl TyRead,
        root: TyId,
    ) -> Option<ContentHash> {
        self.held_type_hash_checked(program, types, root).ok()
    }

    pub(super) fn held_type_hash_checked(
        &mut self,
        program: &Program,
        types: &mut impl TyRead,
        root: TyId,
    ) -> Result<ContentHash, PackWitnessError> {
        let name = |types: &_, ty| closed_type_text(&program.decls, types, ty);
        let root_text =
            name(types, root).ok_or_else(|| non_closed_error(&program.decls, types, None, root))?;
        let mut seen = HashSet::default();
        let mut discovered: Vec<(String, TyId, [Vec<String>; 4])> = Vec::new();
        let mut pending = vec![root];
        while let Some(ty) = pending.pop() {
            let spelling =
                name(types, ty).ok_or_else(|| non_closed_error(&program.decls, types, None, ty))?;
            if !seen.insert(spelling.clone()) {
                continue;
            }
            let mut edges: [Vec<TyId>; 4] = Default::default();
            match types.kind(ty).clone() {
                TyKind::Adt(id, args) => {
                    edges[3] = program.decls[id.index()]
                        .all_fields()
                        .map(|field| subst(types, field.ty, &args))
                        .collect();
                    edges[0] = args;
                }
                TyKind::Fn(params, result, ..) => {
                    edges[1].extend(params.into_iter().map(|(_, ty)| ty));
                    edges[2].push(result);
                }
                TyKind::Tuple(args) => edges[0] = args,
                TyKind::Array(arg, _) | TyKind::View(arg) => edges[0].push(arg),
                TyKind::Anchored(inner, region) => edges[0].extend([inner, region]),
                TyKind::Unit
                | TyKind::Scalar(_)
                | TyKind::Never
                | TyKind::Region(_)
                | TyKind::Vector(_) => {}
                TyKind::Param(_) | TyKind::Hole | TyKind::Error => {
                    return Err(non_closed_error(&program.decls, types, None, ty));
                }
            }
            let mut edge_names: [Vec<String>; 4] = Default::default();
            for (slot, list) in edges.iter().enumerate() {
                edge_names[slot].reserve(list.len());
                for &child in list {
                    let child_name = name(types, child).ok_or_else(|| {
                        non_closed_error(&program.decls, types, Some(&spelling), child)
                    })?;
                    edge_names[slot].push(child_name);
                }
            }
            pending.extend(edges.into_iter().flatten().rev());
            discovered.push((spelling, ty, edge_names));
        }
        // Compute native closures bottom-up in true DFS post-order so an
        // unlayoutable inner type is blamed rather than an outer wrapper or
        // callable signature that reaches it through a shared edge.
        let by_spelling: HashMap<&str, usize> = discovered
            .iter()
            .enumerate()
            .map(|(i, (s, _, _))| (s.as_str(), i))
            .collect();
        let mut visited = vec![false; discovered.len()];
        let mut post_order = Vec::with_capacity(discovered.len());
        let mut stack = vec![(0usize, false)];
        while let Some((idx, done)) = stack.pop() {
            if done {
                post_order.push(idx);
                continue;
            }
            if visited[idx] {
                continue;
            }
            visited[idx] = true;
            stack.push((idx, true));
            for child_name in discovered[idx].2.iter().flatten().rev() {
                if let Some(&child_idx) = by_spelling.get(child_name.as_str())
                    && !visited[child_idx]
                {
                    stack.push((child_idx, false));
                }
            }
        }
        let mut closures = vec![None; discovered.len()];
        for index in post_order {
            let (spelling, ty, _) = &discovered[index];
            if needs_node_native_hash(program, types, *ty) {
                let hash =
                    self.pack_native_hash(program, types, *ty)
                        .ok_or_else(|| PackWitnessError {
                            ty: Some(spelling.clone()),
                            reason: PackWitnessReason::NoNativeLayout,
                        })?;
                closures[index] = Some(hash);
            }
        }
        let native = match closures[0] {
            Some(hash) => hash,
            None => {
                self.pack_native_hash(program, types, root)
                    .ok_or_else(|| PackWitnessError {
                        ty: Some(root_text.clone()),
                        reason: PackWitnessReason::NoNativeLayout,
                    })?
            }
        };
        let overflow = |ty: Option<&str>| PackWitnessError {
            ty: ty.map(str::to_owned),
            reason: PackWitnessReason::GraphEncodingOverflow,
        };
        let mut nodes = BTreeMap::new();
        for ((spelling, _, edge_names), closure) in discovered.into_iter().zip(closures) {
            let mut node = Vec::new();
            text(&mut node, &spelling).ok_or_else(|| overflow(Some(&spelling)))?;
            match closure {
                Some(closure) => {
                    node.push(1);
                    node.extend_from_slice(&closure.0);
                }
                None => node.push(0),
            }
            for list in &edge_names {
                count(&mut node, list.len()).ok_or_else(|| overflow(Some(&spelling)))?;
                for child in list {
                    text(&mut node, child).ok_or_else(|| overflow(Some(&spelling)))?;
                }
            }
            nodes.insert(spelling, node);
        }
        let mut graph = Vec::new();
        count(&mut graph, nodes.len()).ok_or_else(|| overflow(Some(&root_text)))?;
        for node in nodes.into_values() {
            graph.extend(node);
        }
        Ok(ContentHash::of_parts(
            "hirsel.held-type.v1",
            [root_text.as_bytes(), &native.0, &graph],
        ))
    }

    /// PACK-15 uses the native ABI's implicit context and status. Parameters match
    /// CoreIR's sealed calling convention; every nonempty result uses a caller-owned
    /// destination place, including a scalar result.
    pub fn pack_export_hash(
        &mut self,
        p: &Program,
        t: &mut impl TyRead,
        callable: TyId,
    ) -> Option<ContentHash> {
        self.pack_export_signature(p, t, callable)
            .map(|(_, digest, _)| digest)
    }
}

impl Cx<'_, '_, '_> {
    fn check_pack_outputs(&mut self, entry: TyId, admitted_handle: bool, at: NodeId) -> bool {
        // A generic call borrows an already admitted handle. Creating a new
        // adapter must prove its outputs for every allowed substitution (MEM-12).
        let bounds = &self.params;
        if pack_outputs_admitted(self.p, &mut self.t, entry, |i| {
            admitted_handle || bounds[i as usize] & crate::decls::PACKED != 0
        }) {
            true
        } else {
            self.refuse(
                "PACK-15",
                at,
                "a packed result or mutable parameter must exclude unowned callbacks",
            );
            false
        }
    }

    pub(super) fn pack_call_overload(&self, f: usize, want: Option<Want>) -> (usize, bool) {
        let path = &self.p.fns[f].path;
        let reflect = if path.is_core("code.identity") {
            Some("code.loaded_identity")
        } else if path.is_core("code.revision") {
            Some("code.loaded_revision")
        } else {
            None
        };
        let send_held = path.is_core("code.hold") && want.is_some_and(|w| {
            matches!(
                self.t.kind(w.ty),
                TyKind::Adt(id, _) if self.p.decls[id.index()].path.is_core("code.TransferableHeld")
            )
        });
        let overload = if send_held {
            Some("code.hold_send")
        } else {
            reflect
        };
        let target = overload
            .and_then(|path| self.p.function_id(&DefPath::core(path)))
            .unwrap_or(f);
        (target, reflect.is_some())
    }

    pub(super) fn code_bind(
        &mut self,
        f: usize,
        argument: NodeId,
        want: Option<Want>,
        private: bool,
        n: NodeId,
    ) -> (TyId, Option<ValueId>) {
        let Some(item) = self.named_callee(argument) else {
            if matches!(self.call_target(argument), Some(Target::Missing)) {
                self.halt();
            } else {
                self.refuse(
                    "PACK-14",
                    argument,
                    "code.bind requires a named top-level entry",
                );
            }
            return (ERROR, None);
        };
        if !self.p.fns[item].outlives.is_empty() {
            self.refuse(
                "PACK-14",
                argument,
                "the callable cannot express this entry's outlives constraints",
            );
            return (ERROR, None);
        }
        let Some(callable) = self.checked_function_item(item, argument) else {
            return (ERROR, None);
        };
        let expected = want.and_then(|w| match self.t.kind(w.ty) {
            TyKind::Adt(d, a)
                if if private {
                    self.p.decls[d.index()].path.0.name == "BoundAdapter"
                } else {
                    self.p.decls[d.index()].path.is_core("core.Code")
                } =>
            {
                Some(a[0])
            }
            _ => None,
        });
        let fd = &self.p.fns[item];
        let mut found = vec![None; fd.generics.len()];
        for (i, g) in fd.generics.iter().enumerate() {
            if g.region {
                found[i] = Some(self.t.mk(generic_arg(fd, i)));
            }
        }
        if let Some(expected) = expected
            && let TyKind::Fn(ps, r, _, _) = self.t.kind(callable).clone()
            && let TyKind::Fn(es, er, _, _) = self.t.kind(expected).clone()
        {
            for ((_, ty), (_, et)) in ps.into_iter().zip(es) {
                self.unify(ty, et, &mut found);
            }
            self.unify(r, er, &mut found);
        }
        for (g, arg) in fd.generics.iter().zip(&found) {
            if g.region {
                continue;
            }
            let name = self.p.index.symbols.text(g.name);
            let function = &fd.path.0.name;
            if let Some(ty) = arg {
                if has_hole(&self.t, *ty) {
                    self.refuse(
                        "PACK-14",
                        argument,
                        format!("code.bind leaves type parameter {name} of {function} open"),
                    );
                    return (ERROR, None);
                }
                if super::code_describe::names_region(&self.t, *ty) {
                    self.refuse(
                        "PACK-14",
                        argument,
                        format!(
                            "code.bind cannot name an instance whose type parameter {name} of {function} names a region"
                        ),
                    );
                    return (ERROR, None);
                }
            } else {
                self.refuse(
                    "PACK-14",
                    argument,
                    format!(
                        "code.bind leaves type parameter {name} of {function} open: the expected Code type must fix it"
                    ),
                );
                return (ERROR, None);
            }
        }
        let before = self.out.refusals.len();
        self.determined(
            item,
            &found,
            &mut vec![false; found.len()],
            argument,
            argument,
        );
        if self.out.refusals.len() != before {
            return (ERROR, None);
        }
        let args: Vec<_> = found.into_iter().map(Option::unwrap).collect();
        let ty = subst(&mut self.t, callable, &args);
        if super::pack_export::registration_types(self.p, &self.t, ty).is_some() {
            self.refuse(
                "PACK-14",
                argument,
                "a Place registration is activation-only",
            );
            return (ERROR, None);
        }
        let result = subst(&mut self.t, self.p.fns[f].result, &[ty]);
        // A PACK-17 binding adapter is private to its table, which owns the image.
        if !private && !self.check_pack_outputs(ty, false, n) {
            return (ERROR, None);
        }
        self.builtin_use(f, n);
        (
            result,
            self.lower_code_bind(item, &args, ty, result, private, n),
        )
    }

    /// The toolchain Runner's PACK-17 binding operation that `f` declares.
    pub(super) fn runner_binding(&self, f: usize) -> Option<&'static str> {
        let package = &self.p.fns[f].path.0.package;
        self.runner_binding_name(f)
            .filter(|_| self.p.index.supplied_by_toolchain(package))
    }

    fn runner_binding_name(&self, f: usize) -> Option<&'static str> {
        let path = &self.p.fns[f].path.0;
        if !path.package.package_is("runner", "1") || path.modules != ["runner"] {
            return None;
        }
        ["bound_adapter", "capture_word"]
            .into_iter()
            .find(|name| path.name == *name)
    }

    pub(super) fn bound_adapter_context_hint(&self, want: Option<Want>) -> Option<&'static str> {
        let calls::DiagnosticCallee::Named(f, ..) = self.diagnostic_callee? else {
            return None;
        };
        let package = &self.p.fns[f].path.0.package;
        if self.runner_binding_name(f) != Some("bound_adapter")
            || self.p.index.supplied_by_toolchain(package)
        {
            return None;
        }
        let (Role::StaticFn, _) = self.role_of(want?.ty)? else {
            return None;
        };
        Some(
            "bound_adapter takes a function item only in the toolchain-supplied Runner. To check the toolchain checkout, pass --libraries core from its root",
        )
    }

    /// The address of a typed capture as the word a binding row carries.
    fn binding_word(
        &mut self,
        f: usize,
        vals: &[Option<ValueId>],
        n: NodeId,
    ) -> Option<Option<ValueId>> {
        let _name = self.runner_binding(f)?;
        self.builtin_use(f, n);
        if !self.live() {
            return Some(None);
        }
        let word = Ty::Scalar(Scalar::U64);
        let Some(value) = vals[0] else {
            return Some(None);
        };
        let carried = self.b.values[value.index()];
        let out = match carried {
            Ty::Ptr(_) => {
                let bits = self.value(word);
                self.inst(
                    Inst::Convert {
                        result: bits,
                        flag: None,
                        operand: value,
                        mode: ConvertMode::PtrToInt,
                    },
                    n,
                );
                Some(bits)
            }
            _ => None,
        };
        if out.is_none() {
            self.gap(n, "the binding operand has no address");
        }
        Some(out)
    }

    /// `ExportAbi[F]`: the PACK-14 digest of `F` as four little-endian words,
    /// then F's closed spelling as a static `String`, so a guest mismatch can
    /// report the signature the host pinned.
    fn export_abi_value(
        &mut self,
        hash: &ContentHash,
        spelling: &str,
        ty: TyId,
        n: NodeId,
    ) -> Option<ValueId> {
        if !self.live() {
            return None;
        }
        let string = self.p.core_decl("String")?;
        let string_ty = self.t.mk(TyKind::Adt(string, vec![]));
        let text = self.static_string(spelling.as_bytes(), string_ty, true, n);
        self.temp(string_ty, text);
        let id = self.runtime_type(ty, n)?;
        let to = self.new_slot(PlaceTy::Declared(id), n);
        let u64t = Ty::Scalar(Scalar::U64);
        for (k, word) in hash.0.chunks_exact(8).enumerate() {
            let value = self.konst(u64t, u64::from_le_bytes(word.try_into().unwrap()), n)?;
            let offset = self.konst(u64t, 8 * k as u64, n)?;
            self.runtime_store(to, &[Step::Field(0), Step::Byte(offset)], u64t, value, n);
        }
        let field = self.runtime_field(to, &[Step::Field(1)], string_ty, n)?;
        let string_id = self.runtime_type(string_ty, n)?;
        self.copy_to(field, text?, string_id, n);
        let value = self.pointer(to, n);
        self.temp(ty, Some(value));
        Some(value)
    }

    pub(super) fn pack_named_call(
        &mut self,
        f: usize,
        tys: &[TyId],
        args: &[NodeId],
        vals: &[Option<ValueId>],
        result: TyId,
        n: NodeId,
    ) -> Option<(TyId, Option<ValueId>)> {
        if let Some(word) = self.binding_word(f, vals, n) {
            return Some((result, word));
        }
        let g = &self.p.fns[f];
        if g.path.is_core("compiler.export_abi") {
            self.builtin_use(f, n);
            let hash = self.e.pack_export_hash(self.p, &mut self.t, tys[0]);
            let spelling = closed_type_text(&self.p.decls, &self.t, tys[0]);
            let (Some(hash), Some(spelling)) = (hash, spelling) else {
                self.refuse("PACK-14", n, "export_abi requires a closed callable type");
                return Some((ERROR, None));
            };
            let value = self.export_abi_value(&hash, &spelling, result, n);
            return Some((result, value));
        }
        if !(g.path.0.modules == ["code"] && g.path.package_is("core", "1")) {
            return None;
        }
        if matches!(g.path.0.name.as_str(), "load" | "slot" | "activate")
            && !self.check_pack_outputs(tys[0], false, n)
        {
            return Some((ERROR, None));
        }
        match g.path.0.name.as_str() {
            "load" => {
                self.builtin_use(f, n);
                Some((result, self.lower_code_load(tys[0], vals, result, n)))
            }
            "slot" => {
                self.builtin_use(f, n);
                Some((result, self.lower_code_slot(tys[0], vals[0], result, n)))
            }
            "activate" => {
                self.builtin_use(f, n);
                Some((result, self.lower_code_activate(tys[0], vals, result, n)))
            }
            "share" => {
                self.builtin_use(f, n);
                Some((result, self.lower_code_share(vals[0], result, n)))
            }
            "hold" | "take_as" | "hold_send" => {
                if g.path.0.name == "take_as"
                    && !matches!(
                        self.t.kind(tys[1]),
                        TyKind::Adt(id, _)
                            if self.p.decls[id.index()].path.is_core("core.Held")
                                || self.p.decls[id.index()].path.is_core("code.TransferableHeld")
                    )
                {
                    self.refuse("PACK-16", args[0], "take_as consumes a Held value");
                    return Some((ERROR, None));
                }
                self.builtin_use(f, n);
                let extract = g.path.0.name == "take_as";
                let value = self.held_witness(tys[0], n).and_then(|hash| {
                    if extract {
                        self.held_take(tys[0], vals[0]?, hash, result, n)
                    } else {
                        self.held_new(tys[0], vals[0], hash, result, n)
                    }
                });
                Some((result, value))
            }
            _ => None,
        }
    }

    #[allow(clippy::too_many_arguments)]
    /// Reflection accepts either handle. A pin fixes its payload, not the private
    /// operation's whole-handle slot. Give an open producer its declared carrier.
    pub(super) fn reflect_operand_hint(&mut self, source: usize, mut e: NodeId, pin: TyId) -> TyId {
        while self.kind(e) == NodeKind::Group {
            e = self.kids(e)[0];
        }
        if self.kind(e) == NodeKind::Call
            && let Some(f) = self.named_callee(self.kids(e)[0])
            && let TyKind::Adt(d, _) = *self.t.kind(self.p.fns[f].result)
            && self.p.decls[d.index()].path.is_core("core.Code")
        {
            return self.t.mk(TyKind::Adt(d, vec![pin]));
        }
        subst(&mut self.t, self.p.fns[source].params[0].ty, &[pin])
    }

    pub(super) fn pack_reflect_call(
        &mut self,
        source_function: usize,
        _f: usize,
        tys: &[TyId],
        vals: &[Option<ValueId>],
        arg: NodeId,
        result: TyId,
        n: NodeId,
    ) -> Option<ValueId> {
        match self.t.kind(self.bare(tys[0])).clone() {
            TyKind::Adt(id, a) if self.p.decls[id.index()].role == Some(Role::StaticFn) => {
                self.emit_call(source_function, &a, vals, result, n)
            }
            TyKind::Adt(id, _) if self.p.decls[id.index()].path.is_core("core.Code") => {
                if self.p.fns[source_function].path.is_core("code.identity") {
                    self.lower_code_identity(vals[0], result, n)
                } else {
                    self.lower_code_revision(vals[0], result, n)
                }
            }
            TyKind::Error => None,
            _ => {
                self.refuse(
                    "PACK-14",
                    arg,
                    "code reflection requires a StaticFn or Code handle",
                );
                None
            }
        }
    }

    pub(super) fn pack_callee(
        &mut self,
        ty: TyId,
        dispatch: bool,
        callee: NodeId,
        slot_hint: Option<Want>,
    ) -> Result<Option<TyId>, ()> {
        let entry = match self.t.kind(ty) {
            TyKind::Adt(id, args)
                if self.p.decls[id.index()].path.is_core(if dispatch {
                    "core.CodeSlot"
                } else {
                    "core.Code"
                }) =>
            {
                Some(args[0])
            }
            _ => None,
        };
        if let Some(slot) = slot_hint {
            self.coerce(ty, slot, callee);
        }
        if dispatch && entry.is_none() {
            self.refuse("PACK-14", callee, "dispatch requires a typed code slot");
            return Err(());
        }
        if let Some(signature) = entry
            && !self.check_pack_outputs(signature, true, callee)
        {
            return Err(());
        }
        Ok(entry)
    }

    pub(super) fn pack_waits_call_refused(
        &mut self,
        waits: bool,
        entry: Option<TyId>,
        dispatch: bool,
        n: NodeId,
    ) -> bool {
        if waits && entry.is_some() && !dispatch {
            self.refuse(
                "PACK-14",
                n,
                "a synchronous Call cannot invoke a waits entry",
            );
            true
        } else {
            false
        }
    }

    pub(super) fn finish_pack_call(
        &mut self,
        callee_val: Option<ValueId>,
        entry: TyId,
        dispatch: bool,
        result: TyId,
        n: NodeId,
        scratch: &mut super::calls::CallScratch,
    ) -> (TyId, Option<ValueId>) {
        self.lower_pack_call(callee_val, entry, dispatch, result, n, scratch)
    }

    fn held_witness(&mut self, ty: TyId, at: NodeId) -> Option<ValueId> {
        if ty == ERROR {
            return None;
        }
        if !self.holdable(ty) {
            self.refuse(
                "PACK-16",
                at,
                "Held requires an owned-lifetime payload without an uncounted code reference",
            );
            return None;
        }
        let Some(hash) = self.e.held_type_hash(self.p, &mut self.t, ty) else {
            self.refuse(
                "PACK-16",
                at,
                "the operation requires a closed type with a compiled witness",
            );
            return None;
        };
        if !self.live() {
            return None;
        }
        let data = self.e.static_bytes(&hash.0);
        let data_ty = self.e.static_ptr(data);
        let result = self.value(data_ty);
        self.inst(Inst::ReadStatic { result, data }, at);
        Some(result)
    }

    fn holdable(&mut self, root: TyId) -> bool {
        let mut pending = vec![root];
        let mut visited = HashSet::default();
        while let Some(ty) = pending.pop() {
            if !visited.insert(ty) {
                continue;
            }
            if matches!(
                self.type_kind(ty),
                Kind::Scoped | Kind::Region | Kind::Generic
            ) {
                return false;
            }
            match self.t.kind(ty).clone() {
                TyKind::Adt(d, args) => {
                    let decl = &self.p.decls[d.index()];
                    if matches!(decl.role, Some(Role::StaticFn | Role::ForeignHandle)) {
                        return false;
                    }
                    if !decl.pack_callable_carrier() {
                        pending.extend(decl.all_fields().map(|f| subst(&mut self.t, f.ty, &args)));
                        if decl.role.is_some() {
                            pending.extend(args);
                        }
                    }
                }
                TyKind::Tuple(xs) => pending.extend(xs),
                TyKind::Array(x, _) => pending.push(x),
                TyKind::Unit | TyKind::Scalar(_) | TyKind::Vector(_) | TyKind::Never => {}
                _ => return false,
            }
        }
        true
    }
}
