use super::*;

impl<'c, 'a> Cx<'c, 'a, '_> {
    pub(super) fn callable_pointer(
        &mut self,
        address: AddressId,
        mode: ReadMode,
        ty: Ty,
        n: NodeId,
    ) -> ValueId {
        let result = self.value(ty);
        self.inst(
            Inst::Read {
                result,
                address,
                mode,
            },
            n,
        );
        result
    }

    /// PROG-9 is a form: the argument names a definition and is never evaluated.
    pub(super) fn code_describe(
        &mut self,
        result: TyId,
        argument: NodeId,
        want: Option<TyId>,
        n: NodeId,
    ) -> (TyId, Option<ValueId>) {
        self.describe_item(result, argument, want, n, false)
    }

    /// A via `to` returns a view anchored to its parameter. It can be named for
    /// a revision without exposing a callable through the public descriptor API.
    pub(super) fn storage_to_descriptor(
        &mut self,
        result: TyId,
        witness: NodeId,
        argument: NodeId,
        n: NodeId,
        owner_hint: Option<TyId>,
    ) -> (TyId, Option<ValueId>) {
        let (owner, _) = self.expr(witness, owner_hint.and_then(expect));
        let TyKind::Adt(_, arguments) = self.t.kind(self.bare(owner)).clone() else {
            return self.gap_ty(witness, "codec storage revision has no owner type");
        };
        let expected = subst(&mut self.t, result, &arguments);
        let TyKind::Adt(d, _) = *self.t.kind(expected) else {
            return self.gap_ty(n, "codec storage revision has no descriptor type");
        };
        let parameter = self.t.mk(TyKind::Param(0));
        let carrier = self.t.mk(TyKind::Adt(d, vec![parameter]));
        self.describe_item(carrier, argument, Some(expected), n, true)
    }

    fn describe_item(
        &mut self,
        result: TyId,
        argument: NodeId,
        want: Option<TyId>,
        n: NodeId,
        revision_only: bool,
    ) -> (TyId, Option<ValueId>) {
        let Some(item) = self.named_callee(argument) else {
            if matches!(self.call_target(argument), Some(Target::Missing)) {
                self.halt();
            } else {
                self.refuse(
                    "PROG-9",
                    argument,
                    "code.describe requires the name of a top-level function",
                );
            }
            return (ERROR, None);
        };
        let fd = &self.p.fns[item];
        let callable = if revision_only {
            fd.callable
        } else if let Some(callable) = self.checked_function_item(item, argument) {
            callable
        } else {
            return (ERROR, None);
        };
        let expected = want.and_then(|ty| match self.t.kind(ty) {
            TyKind::Adt(d, args) if self.p.decls[d.index()].role == Some(Role::StaticFn) => {
                Some(args[0])
            }
            _ => None,
        });
        let mut found = vec![None; fd.generics.len()];
        for (i, g) in fd.generics.iter().enumerate() {
            if g.region {
                found[i] = Some(self.t.mk(generic_arg(fd, i)));
            }
        }
        let generic = fd.generics.iter().any(|g| !g.region);
        let mut fits = true;
        if generic && let Some(expected) = expected {
            match (self.t.kind(callable).clone(), self.t.kind(expected).clone()) {
                (TyKind::Fn(ps, r, waits, _), TyKind::Fn(es, er, ew, _)) => {
                    fits = ps.len() == es.len() && waits.fits(ew);
                    for ((mode, ty), (em, et)) in ps.into_iter().zip(es) {
                        fits &= self.unify(ty, et, &mut found) && mode == em;
                    }
                    if !revision_only {
                        fits &= self.unify(r, er, &mut found);
                    }
                }
                (_, TyKind::Hole) => {}
                _ => fits = false,
            }
        }
        for (g, arg) in fd.generics.iter().zip(&found) {
            if g.region {
                continue;
            }
            let name = self.p.index.symbols.text(g.name);
            let function = &fd.path.0.name;
            if let Some(ty) = arg {
                if names_region(&self.t, *ty) {
                    self.refuse("PROG-9", argument, format!(
                        "code.describe cannot name an instance whose type parameter {name} of {function} names a region"
                    ));
                    return (ERROR, None);
                }
            } else {
                let mut row = refusal("PROG-9", self.cause(argument), format!(
                    "code.describe leaves type parameter {name} of {function} open: the expected StaticFn type must fix it"
                )).with_comparison(self.shown_in(callable, fd), format!("a closed instance of {function}"));
                use hirsel_core_resolve::comparison::{ComparisonSite, Constraint, Difference};
                self.basic_evidence(&mut row, Difference::Unresolved, Some(0));
                if let Some(c) = &mut row.comparison {
                    c.provided.site = Some(ComparisonSite::Header(fd.path.clone(), vec![]));
                    c.origin = Constraint::Unknown;
                }
                self.push_refusal(row);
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
        let args = found.into_iter().map(Option::unwrap).collect::<Vec<_>>();
        let ty = subst(&mut self.t, callable, &args);
        if !fits {
            self.refuse_callable_fit(argument, ty, expected.unwrap());
            return (ERROR, None);
        }
        // A descriptor's view of the callable can use weaker effect guarantees.
        // Its identity and adapter still come from the declared function.
        let carried = if revision_only {
            expected.expect("the generated codec fixes the owner type")
        } else if let Some(expected) = expected
            && let TyKind::Fn(_, _, outer, Callable::Plain) = *self.t.kind(expected)
            && let TyKind::Fn(params, result, inner, kind) = self.t.kind(ty).clone()
            && inner != outer
            && inner.fits(outer)
        {
            self.t.mk(TyKind::Fn(params, result, outer, kind))
        } else {
            ty
        };
        let result = subst(&mut self.t, result, &[carried]);
        if !self.live() {
            return (result, None);
        }
        let depends_on_enclosing = fd
            .generics
            .iter()
            .zip(&args)
            .any(|(g, &ty)| !g.region && has_param(&self.t, ty));
        let raw = match self.instance_row(item, &args, argument) {
            Ok((raw, _)) => raw,
            Err(what) => return self.gap_ty(argument, what),
        };
        let Some(recipe) = self.code_identity_recipe(item, raw, &args) else {
            return self.gap_ty(argument, "StaticFn identity source is not built");
        };
        let function = if revision_only {
            let Some(stub) = self.revision_stub(raw, carried, n, depends_on_enclosing) else {
                return (result, None);
            };
            stub
        } else if let Some(adapter) =
            self.item_descriptor_adapter(raw, item, &args, ty, n, depends_on_enclosing)
        {
            adapter
        } else {
            return (result, None);
        };
        let (identity, length) = if depends_on_enclosing {
            if let Some(template) = self.nested.get_mut(&function) {
                template.descriptor_adapter = Some(raw);
            }
            self.descriptor_recipes.functions.insert(function, recipe);
            (
                self.e
                    .static_bytes(&[hirsel_core_ids::CODE_IDENTITY_VERSION]),
                None,
            )
        } else {
            self.nested.remove(&function);
            let bytes = recipe.render(&[]).expect("closed descriptor recipe");
            (self.e.static_bytes(&bytes), Some(bytes.len() as u64))
        };
        let func_sig = self.e.module.functions[function.index()].signature;
        let desc_ty = self.e.desc_ptr(func_sig);
        let descriptor = self.value(desc_ty);
        self.inst(
            Inst::DescriptorRef {
                result: descriptor,
                function,
                identity,
                spawn: None,
            },
            n,
        );
        self.static_fns
            .insert(descriptor, (function, identity, length));
        self.temp(result, Some(descriptor));
        (result, Some(descriptor))
    }

    /// A 1-block revision stub of `indirect_signature(carried)` referencing `raw`
    /// so `storage_to_descriptor` preserves revision reach while matching `Descriptor(g)`.
    fn revision_stub(
        &mut self,
        raw: FuncId,
        carried: TyId,
        n: NodeId,
        depends_on_enclosing: bool,
    ) -> Option<FuncId> {
        let TyKind::Fn(params, result, _, _) = self.t.kind(carried).clone() else {
            return None;
        };
        let signature = match self.indirect_signature(&params, result, &mut vec![]) {
            Ok(sig) => sig,
            Err(what) => {
                self.gap(n, what);
                return None;
            }
        };
        let mut key =
            self.e.module.instances[self.e.module.functions[raw.index()].instance.index()].clone();
        if depends_on_enclosing {
            let enclosing = self.func.expect("a live body has a function row");
            key.definition
                .item_mut()
                .name
                .push_str(&format!("$revision-template[{}]", enclosing.0));
        } else {
            key.definition
                .item_mut()
                .name
                .push_str(hirsel_core_ir::REVISION_STUB_SUFFIX);
        }
        if let Some(existing) = self.e.find_func(&key) {
            return Some(existing);
        }
        let mut child = Cx::new(self.p, self.definition, self.e);
        let mut fd = self.fd.as_ref().clone();
        fd.params.clear();
        if !depends_on_enclosing {
            fd.generics.clear();
            fd.has_region_parameters = false;
        }
        fd.result = result;
        fd.drop_of = None;
        fd.clone_of = None;
        fd.body = None;
        fd.path = key.definition.clone();
        child.fd = std::borrow::Cow::Owned(fd);
        child.entry = false;
        child.generated = true;
        std::mem::swap(&mut child.t, &mut self.t);
        let sig = child.e.module.signatures[signature.index()].clone();
        let row = child.e.add_function(key, sig.clone());
        child.e.install_source_signature(row, signature);
        child.func = Some(row);
        let mut entry_tys = Vec::with_capacity(sig.params.len() + 1);
        if let Some(dest) = sig.dest {
            entry_tys.push(child.e.decl_ptr(dest));
        }
        for p in &sig.params {
            entry_tys.push(p.word(|place| child.e.place_ptr(place)));
        }
        let block = child.new_block(&entry_tys);
        child.start(block);
        let raw_sig = child.e.module.functions[raw.index()].signature;
        let raw_ty = child.e.fn_ptr(raw_sig);
        let reach = child.value(raw_ty);
        child.inst(
            Inst::FunctionRef {
                result: reach,
                function: raw,
            },
            n,
        );
        child.end(Terminator::Unreachable, Some(n));
        std::mem::swap(&mut child.t, &mut self.t);
        let out = child.finish();
        if let Some(template) = out.template {
            self.nested.insert(row, template);
        }
        self.out.merge_refusals(out.refusals, out.resource_refusal);
        self.out.gaps.extend(out.gaps);
        if out.function.is_none() {
            self.halt();
            return None;
        }
        Some(row)
    }

    /// Item `f` at `types` as a plain `fn` value of type `ty`, calling row
    /// `function`, into `result`.
    ///
    /// A unit's entry is a plain `fn(take X) -> R` value that may arrive
    /// through any parameter, so a recorded spawn finds its PROG-9 identity
    /// by its code word ([recording](../../../../docs/recording.md), "Helper
    /// stream header"). Each item made such a value defines the descriptor of
    /// the row its value calls; the link indexes every descriptor.
    pub(super) fn item_value(
        &mut self,
        result: ValueId,
        f: usize,
        types: &[TyId],
        function: FuncId,
        ty: TyId,
        n: NodeId,
    ) {
        self.inst(Inst::FunctionRef { result, function }, n);
        let TyKind::Fn(params, r, _, Callable::Plain) = self.t.kind(ty).clone() else {
            return;
        };
        let [(Mode::Take, x)] = params[..] else {
            return;
        };
        let Ok((raw, _)) = self.instance_row(f, types, n) else {
            return;
        };
        let Some(recipe) = self.code_identity_recipe(f, raw, types) else {
            return;
        };
        let depends_on_enclosing = self.p.fns[f]
            .generics
            .iter()
            .zip(types)
            .any(|(g, &ty)| !g.region && has_param(&self.t, ty));
        let identity = if depends_on_enclosing {
            // Rendered per instance, as a described generic's is.
            self.descriptor_recipes.functions.insert(function, recipe);
            self.e
                .static_bytes(&[hirsel_core_ids::CODE_IDENTITY_VERSION])
        } else {
            let bytes = recipe.render(&[]).expect("closed descriptor recipe");
            self.e.static_bytes(&bytes)
        };
        // The rows `task.spawn_unit` would start it with, which key its
        // spawn entry.
        let (wrapped, _) = self.task_input_ty(x, r);
        let spawn = self
            .e
            .type_row(self.p, &mut self.t, wrapped)
            .zip(self.e.type_row(self.p, &mut self.t, r))
            .map(|(x, r)| hirsel_core_ir::SpawnTypes { x, r });
        let func_sig = self.e.module.functions[function.index()].signature;
        let desc_ty = self.e.desc_ptr(func_sig);
        let result = self.value(desc_ty);
        self.inst(
            Inst::DescriptorRef {
                result,
                function,
                identity,
                spawn,
            },
            n,
        );
    }

    pub(super) fn code_identity_recipe(
        &self,
        item: usize,
        raw: FuncId,
        args: &[TyId],
    ) -> Option<crate::identity::DescriptorRecipe> {
        let key = &self.e.module.instances[self.e.module.functions[raw.index()].instance.index()];
        crate::identity::instance_identity(&self.p.decls, &self.t, &self.p.fns[item], key, args)
    }

    /// The descriptor pointer of `value`, a `StaticFn[F]`.
    pub(super) fn code_descriptor(&mut self, value: ValueId, n: NodeId) -> Option<ValueId> {
        if let Some(&(function, identity, _)) = self.static_fns.get(&value) {
            let func_sig = self.e.module.functions[function.index()].signature;
            let desc_ty = self.e.desc_ptr(func_sig);
            let descriptor = self.value(desc_ty);
            self.inst(
                Inst::DescriptorRef {
                    result: descriptor,
                    function,
                    identity,
                    spawn: None,
                },
                n,
            );
            return Some(descriptor);
        }
        let val_ty = self.b.values[value.index()];
        if matches!(self.e.pointee_of(val_ty), Some(Pointee::Descriptor(_))) {
            Some(value)
        } else {
            self.gap(n, "StaticFn identity carriage is not built");
            None
        }
    }
}

pub(super) fn names_region(t: &impl TyRead, ty: TyId) -> bool {
    match t.kind(ty) {
        TyKind::Region(_) | TyKind::Anchored(..) => true,
        TyKind::Tuple(xs) | TyKind::Adt(_, xs) => xs.iter().any(|&x| names_region(t, x)),
        TyKind::View(x) | TyKind::Array(x, _) => names_region(t, *x),
        TyKind::Fn(ps, r, ..) => ps.iter().any(|&(_, x)| names_region(t, x)) || names_region(t, *r),
        _ => false,
    }
}
