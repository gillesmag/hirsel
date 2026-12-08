//! The private offline entry of a checked Replay export.
use super::*;

impl Emitter {
    pub fn emit_replay_adapter(
        &mut self,
        p: &Program,
        item: usize,
    ) -> Option<super::PackExportMeta> {
        let factory = &p.fns[item];
        let TyKind::Adt(_, args) = p.types.kind(factory.result) else {
            return None;
        };
        let args: [TyId; 2] = args.as_slice().try_into().ok()?;
        let helper = DefPath::from_full("runner@1/runner/replay_offline")?;
        let helper = p.function_id(&helper)?;
        let mut c = Cx::new(p, item, self);
        c.generated = true;
        c.entry = false;
        let n = c.header;
        let (raw, _) = c.instance_row(item, &[], n).ok()?;
        let (_, signature) = c.instance_row(helper, &args, n).ok()?;
        let mut sig = c.e.module.signatures[signature.index()].clone();
        let word = Param::Value(Ty::Scalar(Scalar::U64));
        if sig.params.len() != 5
            || !matches!(sig.params[0], Param::Value(Ty::Ptr(_)))
            || sig.params[1..] != [word; 4]
            || !sig.results.is_empty()
        {
            return None;
        }
        let dest = sig.dest?;
        sig.params.remove(0);
        let result_ty = subst(&mut c.t, p.fns[helper].result, &args);
        let mut key =
            c.e.module.instances[c.e.module.functions[raw.index()].instance.index()].clone();
        key.definition.item_mut().name.push_str("$replay_entry");
        let path = key.definition.clone();
        let row = c.e.add_function(key, sig);
        c.func = Some(row);
        let mut generated = factory.clone();
        generated.path = path;
        generated.params.clear();
        generated.generics.clear();
        generated.result = result_ty;
        generated.waits = true;
        generated.body = None;
        c.fd = std::borrow::Cow::Owned(generated);
        let scalar = Ty::Scalar(Scalar::U64);
        let dest_ptr = c.e.ptr(Pointee::Place(PlaceTy::Declared(dest)));
        let first = c.new_block(&[dest_ptr, scalar, scalar, scalar, scalar]);
        c.start(first);
        let incoming = c.block_params(first);
        let callable = c.item_descriptor_adapter(raw, item, &[], factory.callable, n, false)?;
        let identity = c.code_identity_recipe(item, raw, &[])?.render(&[])?;
        let data = c.e.static_bytes(&identity);
        let desc_sig = c.e.module.functions[callable.index()].signature;
        let desc_ty = c.e.ptr(Pointee::Descriptor(desc_sig));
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
        let values = [
            Some(descriptor),
            Some(incoming[1]),
            Some(incoming[2]),
            Some(incoming[3]),
            Some(incoming[4]),
        ];
        let result = c.emit_call(helper, &args, &values, result_ty, n);
        let rep = c.rep(result_ty).ok()?;
        let dest = c.address(
            AddressBase::Value(incoming[0]),
            &[],
            PlaceTy::Declared(dest),
            n,
        );
        c.install(dest, rep, result, n);
        c.consume(result, n);
        c.end(Terminator::Return(PoolRange::EMPTY), Some(n));
        let adapter = c.finish().function?;
        let symbols = self.module.link_symbols();
        Some(super::PackExportMeta {
            root: raw,
            adapter,
            adapter_symbol: symbols[adapter.index()].clone(),
            entry_identity: self.module.code_identity(raw),
            descriptor_symbol: None,
            signature: hirsel_core_ir::normal::signature(&self.module, adapter),
            spelling: None,
            waits: true,
        })
    }
}
