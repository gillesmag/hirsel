//! The private PACK-17 activation runs Runner's budgeted registration into an owned
//! binding table.
use super::*;

/// The private adapter, its specialized Runner dependency and its result row.
#[derive(Clone, Copy)]
pub struct PackActivation {
    pub activator: FuncId,
    pub output: TypeId,
}

/// Grant and handle types of the toolchain Runner's registration callable.
pub(in crate::body) fn registration_types(
    p: &Program,
    t: &impl TyRead,
    callable: TyId,
) -> Option<[TyId; 2]> {
    let TyKind::Fn(parameters, result, Marks { waits: false, .. }, Callable::Plain) =
        t.kind(callable)
    else {
        return None;
    };
    let [(Mode::Mut, registry)] = parameters.as_slice() else {
        return None;
    };
    let TyKind::Adt(registry, args) = t.kind(*registry) else {
        return None;
    };
    let registry = &p.decls[registry.index()].path.0;
    if !registry
        .package
        .is_toolchain_runner(p.index.supplied_by_toolchain(&registry.package))
        || registry.modules != ["runner"]
        || registry.name != "Registry"
    {
        return None;
    }
    let TyKind::Adt(result, parts) = t.kind(*result) else {
        return None;
    };
    let [ok, error] = parts.as_slice() else {
        return None;
    };
    let TyKind::Adt(error, _) = t.kind(*error) else {
        return None;
    };
    if *ok != UNIT
        || !p.decls[result.index()].path.is_core("core.Result")
        || p.decls[error.index()].path != DefPath::from_full("runner@1/runner/RegisterError")?
    {
        return None;
    }
    args.as_slice().try_into().ok()
}

fn schema_handles(p: &Program, t: &impl TyRead, callable: TyId) -> Option<TyId> {
    let TyKind::Fn(parameters, output, Marks { waits: false, .. }, Callable::Plain) =
        t.kind(callable)
    else {
        return None;
    };
    let [(Mode::Mut, declare)] = parameters.as_slice() else {
        return None;
    };
    let TyKind::Adt(d, _) = t.kind(*declare) else {
        return None;
    };
    let TyKind::Adt(result, parts) = t.kind(*output) else {
        return None;
    };
    let [ok, error] = parts.as_slice() else {
        return None;
    };
    let TyKind::Adt(e, _) = t.kind(*error) else {
        return None;
    };
    let declaration = &p.decls[d.index()].path;
    (p.decls[result.index()].path.is_core("core.Result")
        && declaration == &DefPath::from_full("store@1/store/Declare")?
        && p.index.supplied_by_toolchain(&declaration.0.package)
        && p.decls[e.index()].path == DefPath::from_full("store@1/store/Error")?)
    .then_some(*ok)
}

impl Program<'_> {
    /// The handle type of a closed Runner registration or Store schema.
    pub fn place_registration_handles(&self, function: &FnDecl) -> Option<TyId> {
        if function.generics.iter().any(|g| !g.region) {
            return None;
        }
        let [_, handles] = registration_types(self, &self.types, function.callable)?;
        Some(handles)
    }

    pub fn place_schema_handles(&self, function: &FnDecl) -> Option<TyId> {
        if function.generics.iter().any(|g| !g.region) {
            return None;
        }
        schema_handles(self, &self.types, function.callable)
    }
}

impl Emitter {
    /// Resolve the schema of an explicitly paired packed Place. Its handle type
    /// must equal the registration's H before either descriptor is erased.
    pub fn pack_schema(
        &mut self,
        p: &Program,
        registration: &hirsel_core_ids::module_build::ExportSelection,
        schema: &hirsel_core_ids::module_build::ExportSelection,
    ) -> Option<(FuncId, Vec<u8>)> {
        let reg = p.function_id(&registration.definition)?;
        let reg_args = self.pack_selection(p, reg, registration)?;
        let item = p.function_id(&schema.definition)?;
        let types = self.pack_selection(p, item, schema)?;
        let mut c = Cx::new(p, item, self);
        let registration = subst(&mut c.t, p.fns[reg].callable, &reg_args);
        let [_, handles] = registration_types(p, &c.t, registration)?;
        let callable = subst(&mut c.t, p.fns[item].callable, &types);
        if schema_handles(p, &c.t, callable)? != handles {
            return None;
        }
        let (raw, _) = c.instance_row(item, &types, c.header).ok()?;
        let identity = c.code_identity_recipe(item, raw, &types)?.render(&[])?;
        Some((raw, identity))
    }

    /// Derive the activation from the selected declaration while its source types
    /// and the provenance of its Registry are still available.
    pub fn emit_pack_activation(
        &mut self,
        p: &Program,
        item: usize,
        types: &[TyId],
    ) -> Option<(super::PackExportMeta, PackActivation)> {
        let fd = &p.fns[item];
        let mut c = Cx::new(p, item, self);
        let callable_ty = subst(&mut c.t, fd.callable, types);
        let args = registration_types(p, &c.t, callable_ty)?;
        let helper = p.function_id(&DefPath::from_full("runner@1/runner/bound_place")?)?;
        c.generated = true;
        c.entry = false;
        let n = c.header;
        let (raw, row, result_ty, activation) =
            c.activation_declaration(item, types, &args, helper)?;
        let path = c.e.module.instances[c.e.module.functions[row.index()].instance.index()]
            .definition
            .clone();
        c.func = Some(row);
        let mut generated = fd.clone();
        generated.path = path;
        generated.params.clear();
        generated.generics.clear();
        generated.result = result_ty;
        generated.body = None;
        c.fd = std::borrow::Cow::Owned(generated);
        let dest_ptr = c.e.decl_ptr(activation.output);
        let first = c.new_block(&[dest_ptr, Ty::Scalar(Scalar::U64)]);
        c.start(first);
        let incoming = c.block_params(first);
        let callable = c.item_descriptor_adapter(raw, item, types, callable_ty, n, false)?;
        let identity = c.code_identity_recipe(item, raw, types)?.render(&[])?;
        let data = c.e.static_bytes(&identity);
        let callable_sig = c.e.module.functions[callable.index()].signature;
        let desc_ty = c.e.desc_ptr(callable_sig);
        let descriptor = c.value(desc_ty);
        c.inst(
            Inst::DescriptorRef {
                result: descriptor,
                function: callable,
                identity: data,
                spawn: None,
            },
            n,
        );
        let result = c.emit_call(
            helper,
            &args,
            &[Some(descriptor), Some(incoming[1])],
            result_ty,
            n,
        );
        let rep = c.rep(result_ty).ok()?;
        let dest = c.address(AddressBase::Value(incoming[0]), &[], rep.stored()?, n);
        c.install(dest, rep, result, n);
        c.consume(result, n);
        c.end(Terminator::Return(PoolRange::EMPTY), Some(n));
        let adapter = c.finish().function?;
        let symbols = self.module.link_symbols();
        let signature = hirsel_core_ir::normal::signature(&self.module, callable);
        let meta = super::PackExportMeta {
            root: raw,
            adapter,
            adapter_symbol: symbols[adapter.index()].clone(),
            entry_identity: self.module.code_identity(raw),
            descriptor_symbol: Some(
                self.module
                    .descriptor_symbol(callable, &symbols[callable.index()]),
            ),
            signature,
            spelling: None,
            waits: false,
        };
        Some((meta, activation))
    }
}

impl Cx<'_, '_, '_> {
    fn activation_declaration(
        &mut self,
        item: usize,
        types: &[TyId],
        registry: &[TyId; 2],
        helper: usize,
    ) -> Option<(FuncId, FuncId, TyId, PackActivation)> {
        let result = subst(&mut self.t, self.p.fns[helper].result, registry);
        let output = self.e.type_row(self.p, &mut self.t, result)?;
        let (raw, _) = self.instance_row(item, types, self.header).ok()?;
        let mut key =
            self.e.module.instances[self.e.module.functions[raw.index()].instance.index()].clone();
        key.definition.item_mut().name.push_str("$pack_place_bind");
        let sig = Signature::new(
            vec![Param::Value(Ty::Scalar(Scalar::U64))],
            vec![],
            Some(output),
        );
        let row = self.e.add_function(key, sig);
        self.e.module.functions[row.index()].pack_export = true;
        let (activator, _) = self.instance_row(helper, registry, self.header).ok()?;
        Some((raw, row, result, PackActivation { activator, output }))
    }

    pub(in crate::body) fn check_placement_reference(
        &mut self,
        f: usize,
        vals: &[Option<ValueId>],
        n: NodeId,
    ) -> bool {
        let path = &self.p.fns[f].path.0;
        if path.name != "launch_factory"
            || path.modules != ["runner"]
            || !path
                .package
                .is_toolchain_runner(self.p.index.supplied_by_toolchain(&path.package))
        {
            return true;
        }
        if self.reference_placement(vals, n).is_some() {
            return true;
        }
        self.refuse(
            "PACK-17",
            n,
            "Serve requires a named checked Place registration and factory",
        );
        false
    }

    fn selected_item(&mut self, value: ValueId) -> Option<(usize, Vec<TyId>)> {
        let (_, name, _) = *self.static_fns.get(&value)?;
        let selected = hirsel_core_ids::module_build::ExportSelection::from_descriptor(
            self.e.module.statics[name.index()].literal_bytes()?,
        )?;
        let item = self.p.function_id(&selected.definition)?;
        Some((item, self.e.pack_selection(self.p, item, &selected)?))
    }

    /// The two references pin the private entry bodies through ordinary PROG-10
    /// slots. Neither registration nor serving runs during describe.
    fn reference_placement(&mut self, vals: &[Option<ValueId>], n: NodeId) -> Option<()> {
        let [_, Some(registration), _, Some(factory)] = vals else {
            return None;
        };
        let (item, types) = self.selected_item(*registration)?;
        let callable = subst(&mut self.t, self.p.fns[item].callable, &types);
        let registry = registration_types(self.p, &self.t, callable)?;
        let helper = self
            .p
            .function_id(&DefPath::from_full("runner@1/runner/bound_place")?)?;
        let (registration, activation, _, binding) =
            self.activation_declaration(item, &types, &registry, helper)?;

        let (item, types) = self.selected_item(*factory)?;
        let callable = subst(&mut self.t, self.p.fns[item].callable, &types);
        let (sig, _, _) = self
            .e
            .pack_export_signature(self.p, &mut self.t, callable)?;
        let (raw, _) = self.instance_row(item, &types, n).ok()?;
        let mut key =
            self.e.module.instances[self.e.module.functions[raw.index()].instance.index()].clone();
        key.definition.item_mut().name.push_str("$pack_export");
        let server = self.e.add_function(key, sig);
        self.e.module.functions[server.index()].pack_export = true;
        for (function, targets) in [
            (activation, vec![registration, binding.activator]),
            (server, vec![raw]),
        ] {
            self.e.module.placement_targets.insert(function, targets);
            let fn_sig = self.e.module.functions[function.index()].signature;
            let fn_ty = self.e.fn_ptr(fn_sig);
            let result = self.value(fn_ty);
            self.inst(Inst::FunctionRef { result, function }, n);
        }
        Some(())
    }
}
