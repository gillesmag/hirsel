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
    let TyKind::Fn(parameters, result, false, Callable::Plain) = t.kind(callable) else {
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
        let TyKind::Fn(parameters, output, false, Callable::Plain) = c.t.kind(callable) else {
            return None;
        };
        let [(Mode::Mut, declare)] = parameters.as_slice() else {
            return None;
        };
        let TyKind::Adt(d, _) = c.t.kind(*declare) else {
            return None;
        };
        let TyKind::Adt(result, parts) = c.t.kind(*output) else {
            return None;
        };
        let [ok, error] = parts.as_slice() else {
            return None;
        };
        let TyKind::Adt(e, _) = c.t.kind(*error) else {
            return None;
        };
        let declaration = &p.decls[d.index()].path;
        if *ok != handles
            || !p.decls[result.index()].path.is_core("core.Result")
            || declaration != &DefPath::from_full("store@1/store/Declare")?
            || !p.index.supplied_by_toolchain(&declaration.0.package)
            || p.decls[e.index()].path != DefPath::from_full("store@1/store/Error")?
        {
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
        let result_ty = subst(&mut c.t, p.fns[helper].result, &args);
        let output = c.e.type_row(p, &mut c.t, result_ty)?;
        let sig = Signature::new(
            vec![Param::Value(Ty::Scalar(Scalar::U64))],
            vec![],
            Some(output),
        );
        let mut path = fd.path.clone();
        path.0.name.push_str("$pack_place_bind");
        let row = c.e.function(&path, sig);
        c.e.module.functions[row.index()].pack_export = true;
        c.func = Some(row);
        let mut generated = fd.clone();
        generated.path = path;
        generated.params.clear();
        generated.generics.clear();
        generated.result = result_ty;
        generated.body = None;
        c.fd = std::borrow::Cow::Owned(generated);
        let first = c.new_block(&[Ty::Ptr, Ty::Scalar(Scalar::U64)]);
        c.start(first);
        let incoming = c.block_params(first);
        let (raw, _) = c.instance_row(item, types, n).ok()?;
        let callable = c.item_descriptor_adapter(raw, item, types, callable_ty, n, false)?;
        let identity = c.code_identity_recipe(item, raw, types)?.render(&[])?;
        let data = c.e.static_bytes(&identity);
        let descriptor = c.value(Ty::Ptr);
        c.inst(
            Inst::DescriptorRef {
                result: descriptor,
                function: callable,
                identity: data,
                spawn: None,
            },
            n,
        );
        let word = c.reinterpret(descriptor, Ty::Ptr, Ty::Scalar(Scalar::U64), n)?;
        let (activator, _) = c.instance_row(helper, &args, n).ok()?;
        let result = c.emit_call(
            helper,
            &args,
            &[Some(word), Some(incoming[1])],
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
            waits: false,
        };
        Some((meta, PackActivation { activator, output }))
    }
}
