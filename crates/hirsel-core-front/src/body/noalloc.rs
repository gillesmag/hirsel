use super::*;

pub(super) enum Admits {
    Call(usize),
    Operation(&'static str),
}

impl Cx<'_, '_, '_> {
    pub(super) fn calls_marked(&mut self, f: usize, n: NodeId) {
        let g = &self.p.fns[f];
        if !g.noalloc
            && !g.path.is_core("core.clone")
            && !g.path.is_core("list.clear")
            && !g.path.is_core("list.truncate")
            && !g.path.is_core("list.sort_ordered")
        {
            self.may_admit(n, Admits::Call(f));
        }
    }

    pub(super) fn check_argument_admission(
        &mut self,
        f: usize,
        tys: &[TyId],
        undetermined: bool,
        n: NodeId,
    ) {
        if undetermined {
            return;
        }
        let path = &self.p.fns[f].path;
        if path.is_core("list.sort_ordered") && self.ordered_sort_integer_type(tys[0]) != Some(true)
        {
            self.may_admit(n, Admits::Call(f));
        }
        if path.is_core("core.clone") && self.type_kind(tys[0]) != Kind::Plain {
            self.may_admit(n, Admits::Operation("clones a value that is not plain"));
        }
        if (path.is_core("list.clear") || path.is_core("list.truncate"))
            && crate::decls::noalloc_drop(&self.p.decls, &self.t, tys[0], &self.params) == 0
        {
            self.may_admit(
                n,
                Admits::Operation("drops a list element whose type is not `noalloc_drop`"),
            );
        }
    }

    pub(super) fn invokes_marked(&mut self, marks: Marks, n: NodeId) {
        if !marks.noalloc {
            let what = "invokes a callable without `noalloc`";
            self.may_admit(n, Admits::Operation(what));
        }
    }

    pub(super) fn closure_promise(
        &mut self,
        ty: TyId,
        expected: Option<TyId>,
        out: &mut CoreCheck,
        n: NodeId,
    ) -> Option<TyId> {
        self.out
            .flow
            .noalloc_calls
            .append(&mut out.flow.noalloc_calls);
        let TyKind::Fn(ps, r, marks, kind) = self.t.kind(ty).clone() else {
            return Some(ty);
        };
        let expects =
            expected.is_some_and(|e| matches!(self.t.kind(e), TyKind::Fn(_, _, m, _) if m.noalloc));
        if !expects || marks.noalloc {
            return Some(ty);
        }
        match out.flow.admits.take() {
            Some(admit) => {
                let what = if admit.call {
                    format!("calls '{}'", admit.what)
                } else {
                    admit.what
                };
                let message = format!(
                    "the closure {what}, which may allocate, where a `noalloc` callable is expected"
                );
                self.refuse_compared("LANG-8", n, "not noalloc", "noalloc", message);
                None
            }
            None if out.refusals.is_empty() => {
                let marks = Marks {
                    noalloc: true,
                    ..marks
                };
                Some(self.t.mk(TyKind::Fn(ps, r, marks, kind)))
            }
            None => Some(ty),
        }
    }

    pub(super) fn emits_within_noalloc(&mut self, i: &Inst, n: NodeId) -> bool {
        let what = match i {
            Inst::Alloc { kind, .. } => match kind {
                AllocKind::Environment { .. } => "creates an owning closure",
                AllocKind::Resource { .. } => "creates a resource",
                AllocKind::Region => "allocates in a region",
                AllocKind::Own { .. } => "allocates owned storage",
            },
            Inst::Grow { .. } => "grows owned storage",
            Inst::RegionOpen { .. } => "opens a region",
            _ => return true,
        };
        self.may_admit(n, Admits::Operation(what));
        self.live()
    }

    pub(super) fn may_admit(&mut self, n: NodeId, admits: Admits) {
        if self.out.flow.admits.is_some() {
            return;
        }
        let at = self.p.site(self.at, n);
        let (what, through) = match admits {
            Admits::Call(f) => {
                let g = &self.p.fns[f];
                let path = &g.path.0;
                let prelude = g.path.package_is("core", "1") && path.modules == ["core"];
                let mut name = String::new();
                if !prelude {
                    for module in &path.modules {
                        name.push_str(module);
                        name.push('.');
                    }
                }
                name.push_str(&path.name);
                let local = g.body.is_some() && path.package == self.fd.path.0.package;
                (name, local.then(|| g.path.clone()))
            }
            Admits::Operation(what) => (what.to_owned(), None),
        };
        let call = matches!(admits, Admits::Call(_));
        self.out.flow.admits = Some(flow::Admit {
            at,
            call,
            what: what.clone(),
            through: through.clone(),
        });
        if !self.fd.noalloc {
            return;
        }
        let message = if call {
            format!("noalloc function calls '{what}', which may allocate")
        } else {
            format!("noalloc function {what}, which may allocate")
        };
        if let Some(callee) = through {
            self.out.flow.noalloc_calls.push((at, callee));
        }
        self.refuse("LANG-8", n, message);
    }

    pub(super) fn may_admit_drop(&mut self, id: TypeId, n: NodeId) {
        let admits = self.drop_types.get(&id).is_none_or(|&ty| {
            crate::decls::noalloc_drop(&self.p.decls, &self.t, ty, &self.params) == 0
        });
        if admits {
            self.may_admit(
                n,
                Admits::Operation("drops a value whose type is not `noalloc_drop`"),
            );
        }
    }
}
