//! Function signatures read the completed data declarations. A file interns
//! its own types above that shared prefix. Installing files in source order
//! gives the same program TyIds as fresh lowering, even when an earlier
//! signature introduced or removed a type.
use super::*;
use hirsel_core_ids::ContentHash;
use std::sync::{Arc, Weak};

#[derive(Default)]
pub struct SignatureCache {
    context: Option<ContentHash>,
    pub(crate) data: Option<(ContentHash, crate::layer::DataLayer)>,
    files: Vec<Option<Arc<File>>>,
}

struct File {
    syntax: Weak<hirsel_core_syntax::SyntaxFile>,
    digest: ContentHash,
    kinds: Vec<TyKind>,
    functions: Vec<FnDecl>,
    pending: Vec<Pending>,
}

impl File {
    fn install(&self, p: &mut Program<'_>, first: usize, base: usize) {
        let mut ids = Vec::with_capacity(self.kinds.len());
        let rebind = |ty: &mut TyId, ids: &[TyId]| {
            if let Some(i) = (ty.0 as usize).checked_sub(base) {
                *ty = ids[i];
            }
        };
        for mut kind in self.kinds.iter().cloned() {
            match &mut kind {
                TyKind::Tuple(xs) | TyKind::Adt(_, xs) => {
                    xs.iter_mut().for_each(|t| rebind(t, &ids))
                }
                TyKind::Array(t, _) | TyKind::View(t) => rebind(t, &ids),
                TyKind::Anchored(t, root) => {
                    rebind(t, &ids);
                    rebind(root, &ids);
                }
                TyKind::Fn(params, result, _, _) => {
                    for (_, t) in params {
                        rebind(t, &ids);
                    }
                    rebind(result, &ids);
                }
                TyKind::Error
                | TyKind::Never
                | TyKind::Unit
                | TyKind::Scalar(_)
                | TyKind::Region(_)
                | TyKind::Param(_)
                | TyKind::Hole
                | TyKind::Vector(_) => {}
            }
            ids.push(p.types.intern(kind));
        }
        for (i, mut f) in self.functions.iter().cloned().enumerate() {
            rebind(&mut f.result, &ids);
            rebind(&mut f.callable, &ids);
            for param in &mut f.params {
                rebind(&mut param.ty, &ids);
            }
            for root in &mut f.region_anchors {
                rebind(root, &ids);
            }
            for (a, b) in &mut f.outlives {
                rebind(a, &ids);
                rebind(b, &ids);
            }
            p.fns[first + i] = f;
        }
        for mut check in self.pending.iter().cloned() {
            match &mut check {
                Pending::Assertion { .. } => {
                    unreachable!("a function signature has no data assertions")
                }
                Pending::Bound { ty, .. }
                | Pending::NotScoped { ty, .. }
                | Pending::Array { ty, .. }
                | Pending::CallableResult { ty, .. }
                | Pending::CallableFormal { ty, .. }
                | Pending::ForeignMarker { ty, .. }
                | Pending::ColumnsType { ty, .. } => rebind(ty, &ids),
                Pending::Root { base, root, .. } => {
                    rebind(base, &ids);
                    rebind(root, &ids);
                }
            }
            p.pending.push(check);
        }
    }
}

impl SignatureCache {
    /// Whether declared tables for this data context have been captured.
    pub fn has_data(&self, context: ContentHash) -> bool {
        self.data.as_ref().is_some_and(|(key, _)| *key == context)
    }

    pub(super) fn lower(
        &mut self,
        p: &mut Program<'_>,
        context: ContentHash,
        files: &[ContentHash],
        mut first: usize,
    ) {
        let clean = p.index.diagnostics.is_empty()
            && p.refusals.is_empty()
            && p.gaps.is_empty()
            && p.resource_refusals.is_empty();
        if !clean || self.context != Some(context) {
            self.files.clear();
        }
        self.context = clean.then_some(context);
        self.files.resize_with(files.len(), || None);
        let data = Arc::new(std::mem::take(&mut p.types));
        let base = data.len();
        let mut rows = Vec::new();
        while first < p.fns.len() {
            let file = p.fns[first].at.module as usize;
            let mut end = first + 1;
            while end < p.fns.len() && p.fns[end].at.module as usize == file {
                end += 1;
            }
            let syntax = Arc::downgrade(&p.modules[file].syntax);
            let digest = files[file];
            let row = match &self.files[file] {
                Some(row) if row.digest == digest && row.syntax.ptr_eq(&syntax) => Arc::clone(row),
                _ => {
                    p.types = Types::overlay(Arc::clone(&data));
                    let before = (p.refusals.len(), p.gaps.len(), p.resource_refusals.len());
                    let pending = p.pending.len();
                    for f in first..end {
                        p.lower_signature(f);
                    }
                    let row = Arc::new(File {
                        digest,
                        syntax,
                        kinds: (base..p.types.len())
                            .map(|i| p.types.kind(TyId(i as u32)).clone())
                            .collect(),
                        functions: (first..end).map(|f| p.fns[f].clone()).collect(),
                        pending: p.pending.split_off(pending),
                    });
                    self.files[file] = (clean
                        && before == (p.refusals.len(), p.gaps.len(), p.resource_refusals.len()))
                        .then(|| Arc::clone(&row));
                    row
                }
            };
            rows.push((first, row));
            first = end;
        }
        drop(std::mem::take(&mut p.types));
        p.types = Arc::into_inner(data).expect("signature file overlays are released");
        for (first, row) in rows {
            row.install(p, first, base);
        }
    }
}

impl Program<'_> {
    fn lower_signature(&mut self, f: usize) {
        let at = self.fns[f].at;
        let item = self.item(at);
        if let Some(d) = self.fns[f].drop_of {
            // FAIL-11: `drop(t)` takes the resource `mut`; it cannot move, copy or
            // return it, and has a unit result. It is shielded and may wait.
            let args = (0..self.fns[f].generics.len())
                .map(|i| self.types.intern(TyKind::Param(i as u32)))
                .collect();
            let ty = self.types.intern(TyKind::Adt(d, args));
            let node = item
                .tree
                .children(item.root)
                .iter()
                .copied()
                .find(|&c| item.tree.node(c).kind == NodeKind::Drop)
                .unwrap();
            let name = item.symbol(item.tree.node(node).token.unwrap());
            let site = self.site(at, node);
            let fd = &mut self.fns[f];
            let noalloc = fd.noalloc;
            fd.params = vec![ParamDecl {
                bytes: false,
                name,
                mode: Mode::Mut,
                ty,
                site,
            }];
            fd.callable = self.types.intern(TyKind::Fn(
                vec![(Mode::Mut, ty)],
                UNIT,
                Marks {
                    waits: true,
                    noalloc,
                },
                Callable::Plain,
            ));
            return;
        }
        let generics = self.fns[f].generics.clone();
        let mut params = vec![];
        let mut result = UNIT;
        let visibility = self.fns[f].visibility;
        let mut callable_result = UNIT;
        let mut anchor_nodes = vec![];
        let mut written_roots = vec![];
        let mut waits = false;
        let mut noalloc = false;
        for &c in item.tree.children(item.root) {
            match item.tree.node(c).kind {
                NodeKind::Parameters => {
                    for &p in item.tree.children(c) {
                        let pn = item.tree.node(p);
                        let name = item.symbol(pn.token.unwrap());
                        let tnode = item.tree.children(p)[0];
                        let ty = self.lower_ty(at, tnode, &generics);
                        self.check_exposed_type(at, tnode, visibility);
                        let bytes = pn.kind == NodeKind::BytesParameter;
                        let steps = pn.kind == NodeKind::StepsParameter;
                        if steps && ty != scalar(Scalar::U64) && ty != ERROR {
                            self.refusals.push(refusal(
                                "LANG-5",
                                self.site(at, p),
                                "a `steps` parameter has type `u64`",
                            ));
                        }
                        if bytes && ty != scalar(Scalar::U64) && ty != ERROR {
                            self.refusals.push(refusal(
                                "LANG-5",
                                self.site(at, p),
                                "a `bytes` parameter has type `u64`",
                            ));
                        }
                        params.push(ParamDecl {
                            bytes,
                            name,
                            mode: if steps { Mode::Steps } else { mode_of(pn.kind) },
                            ty,
                            site: self.site(at, p),
                        });
                    }
                }
                NodeKind::ResultType => {
                    let t = item.tree.children(c)[0];
                    fn anchors(
                        item: hirsel_core_syntax::Item<'_>,
                        n: NodeId,
                        out: &mut Vec<NodeId>,
                    ) {
                        let kids = item.tree.children(n);
                        if item.tree.node(n).kind == NodeKind::Anchor {
                            out.push(*kids.last().unwrap());
                        }
                        for &c in kids {
                            anchors(item, c, out);
                        }
                    }
                    anchors(item, t, &mut anchor_nodes);
                    callable_result = self.lower_ty_result(at, t, &generics, true);
                    self.check_exposed_type(at, t, visibility);
                    result = erase_scoped_result(&self.decls, &mut self.types, callable_result);
                    self.fns[f].result_site = self.site(at, t);
                }
                NodeKind::Waits => waits = true,
                NodeKind::Noalloc => noalloc = true,
                NodeKind::Outlives => {
                    for pair in item.tree.children(c).as_chunks::<2>().0 {
                        let a = self.root_ty(at, pair[0]);
                        let b = self.root_ty(at, pair[1]);
                        for (&node, root) in pair.iter().zip([a, b]) {
                            if let TyKind::Region(Root::Parameter(i)) = self.types.kind(root)
                                && !matches!(self.types.kind(params[*i as usize].ty), TyKind::Adt(d, _) if self.decls[d.index()].role == Some(Role::Region))
                            {
                                self.refusals.push(refusal(
                                    "MEM-6",
                                    self.site(at, node),
                                    "an outlives clause names only region parameters",
                                ));
                            }
                        }
                        self.fns[f].outlives.push((a, b));
                    }
                }
                _ => {}
            }
        }
        let mut anchors = vec![];
        for &a in &anchor_nodes {
            let root = self.root_ty(at, a);
            match self.types.kind(root) {
                TyKind::Region(Root::Parameter(i)) => anchors.push(*i),
                TyKind::Region(Root::Generic(_)) => {}
                // An invocation parameter of a returned callable is not captured by this function.
                TyKind::Region(Root::CallableParameter { .. }) => continue,
                _ => self.refusals.push(refusal(
                    "OWN-20",
                    self.site(at, a),
                    format!(
                        "anchor `{}` is not a view or `mut` parameter",
                        path_text(item, a)
                    ),
                )),
            }
            written_roots.push(root);
        }
        let callable = self.types.intern(TyKind::Fn(
            params
                .iter()
                .map(|p| (if p.bytes { Mode::Bytes } else { p.mode }, p.ty))
                .collect(),
            callable_result,
            Marks { waits, noalloc },
            Callable::Plain,
        ));
        let callable = crate::types::bind_callable_roots(&mut self.types, callable);
        let has_region_parameters = params.iter().any(|p| {
            matches!(self.types.kind(p.ty), TyKind::Adt(d, _) if self.decls[d.index()].role == Some(Role::Region))
        });
        let fd = &mut self.fns[f];
        fd.has_region_parameters = has_region_parameters;
        fd.callable = callable;
        fd.region_anchors = written_roots;
        fd.params = params;
        fd.result = result;
        fd.anchors = anchors;
        fd.waits = waits;
        fd.noalloc = noalloc;
        let edges = std::mem::take(&mut fd.outlives);
        let mut pending = vec![];
        let mut seen = vec![];
        for &(source, _) in &edges {
            if fd.outlives.iter().any(|&(a, _)| a == source) {
                continue;
            }
            pending.clear();
            seen.clear();
            pending.push(source);
            while let Some(root) = pending.pop() {
                if seen.contains(&root) {
                    continue;
                }
                seen.push(root);
                fd.outlives.push((source, root));
                pending.extend(
                    edges
                        .iter()
                        .filter(|&&(from, _)| from == root)
                        .map(|&(_, to)| to),
                );
            }
        }
        collect_roots(&self.types, result, &mut fd.region_anchors);
        for &root in &fd.region_anchors {
            if let TyKind::Region(Root::Parameter(i)) = self.types.kind(root) {
                if !fd.anchors.contains(i) {
                    fd.anchors.push(*i);
                }
            }
        }
    }

    /// A root names a region generic, a Region parameter, or a view parameter.

    pub(crate) fn lower_headers(
        &mut self,
        first: usize,
        cache: Option<(
            &mut SignatureCache,
            hirsel_core_ids::ContentHash,
            &[hirsel_core_ids::ContentHash],
        )>,
    ) {
        match cache {
            Some((cache, context, files)) => cache.lower(self, context, files, first),
            None => {
                for f in first..self.fns.len() {
                    self.lower_function_header(f);
                }
            }
        }
    }

    pub(crate) fn lower_data_headers(&mut self) {
        for d in self.decls.base_len()..self.decls.len() {
            self.lower_decl(DeclId(d as u32));
        }
        for f in self.fns.base_len()..self.fns.len() {
            self.lower_function_header(f);
        }
    }

    fn lower_function_header(&mut self, f: usize) {
        self.lower_signature(f);
        let item = self.item(self.fns[f].at);
        if item.tree.node(item.root).kind == NodeKind::CloneHook {
            self.clone_hook(f);
        }
    }
}

// Keccak-f also serves the public SHA-3 sponge. Its source body has the
// identical information-flow obligation even when used only for public data.
pub(super) fn checks_private_operands(path: &DefPath, private_kernel: bool) -> bool {
    private_kernel || path.is_core("sha3.keccak_f")
}

impl FnDecl {
    pub(crate) fn checks_private_operands(&self) -> bool {
        checks_private_operands(&self.path, self.private_kernel)
    }
}
