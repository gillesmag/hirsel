//! The private PACK-17 activation calls Runner's checked, budgeted registration.
use super::*;

/// The private adapter, its specialized Runner dependency and its result row.
#[derive(Clone, Copy)]
pub struct PackActivation {
    pub adapter: FuncId,
    pub placed: FuncId,
    pub output: TypeId,
}

impl Emitter {
    /// Derive the activation from the selected declaration while its source types
    /// and the provenance of its Registry are still available.
    pub fn emit_pack_activation(
        &mut self,
        p: &Program,
        item: usize,
        types: &[TyId],
    ) -> Option<PackActivation> {
        let fd = &p.fns[item];
        let [parameter] = fd.params.as_slice() else {
            return None;
        };
        if fd.waits || parameter.mode != Mode::Mut {
            return None;
        }
        let mut c = Cx::new(p, item, self);
        let param = subst(&mut c.t, parameter.ty, types);
        let TyKind::Adt(registry, args) = c.t.kind(param).clone() else {
            return None;
        };
        let registry = &p.decls[registry.index()].path;
        let package = &registry.0.package;
        if !package.is_toolchain_runner(p.index.supplied_by_toolchain(package))
            || registry.0.modules != ["runner"]
            || registry.0.name != "Registry"
            || args.len() != 2
        {
            return None;
        }
        let ret = subst(&mut c.t, fd.result, types);
        let TyKind::Adt(result, parts) = c.t.kind(ret) else {
            return None;
        };
        let [ok, error] = parts.as_slice() else {
            return None;
        };
        let TyKind::Adt(error, _) = c.t.kind(*error) else {
            return None;
        };
        if *ok != UNIT
            || !p.decls[result.index()].path.is_core("core.Result")
            || p.decls[error.index()].path != DefPath::from_full("runner@1/runner/RegisterError")?
        {
            return None;
        }

        let helper = p.function_id(&DefPath::from_full("runner@1/runner/placed")?)?;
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
        let (raw, _) = c.instance_row(item, types).ok()?;
        let callable_ty = subst(&mut c.t, fd.callable, types);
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
        let (placed, _) = c.instance_row(helper, &args).ok()?;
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
        c.finish().function.map(|adapter| PackActivation {
            adapter,
            placed,
            output,
        })
    }
}
