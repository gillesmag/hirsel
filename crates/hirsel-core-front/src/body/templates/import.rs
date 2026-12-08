use super::*;

pub(super) type Names = crate::layout::ShapeNames;

/// The rows of `closure` in `module`: each position is the module's row of its name or
/// a new row; then the module's closure of the root must be `closure` itself, so a row
/// of the same name that is another type is refused rather than shared.
pub(super) fn import(
    module: &mut Module,
    names: &mut Names,
    closure: &Closure,
) -> Result<TypeId, String> {
    let mut rows = Vec::with_capacity(closure.rows.len());
    let mut fresh = vec![];
    let mut existing = vec![];
    for (position, row) in closure.rows.iter().enumerate() {
        let (id, added) = crate::layout::intern_shape(&mut module.types, names, row.shape.clone());
        let id = TypeId(id.0);
        if added {
            fresh.push((position, id));
        } else if row.hooks[2].is_some() || row.hooks[3].is_some() {
            existing.push((position, id));
        }
        rows.push(id);
    }
    struct Resolver<'a> {
        module: &'a mut Module,
        closure: &'a Closure,
        rows: &'a [TypeId],
        sigs: Vec<Option<SigId>>,
        pts: Vec<Option<PtId>>,
    }
    impl Resolver<'_> {
        fn resolve_pt(&mut self, idx: usize) -> PtId {
            if let Some(id) = self.pts[idx] {
                return id;
            }
            let mut pt = self.closure.pointees[idx].clone();
            struct PtMapper<'a, 'b>(&'a mut Resolver<'b>);
            impl hirsel_core_layout::RefMap for PtMapper<'_, '_> {
                fn ty(&mut self, r: TypeRef) -> TypeRef {
                    TypeRef(self.0.rows[r.index()].0)
                }
                fn sig(&mut self, s: hirsel_core_layout::SigRef) -> hirsel_core_layout::SigRef {
                    hirsel_core_layout::SigRef(self.0.resolve_sig(s.0 as usize).0)
                }
                fn pointee(&mut self, p: hirsel_core_layout::PtRef) -> hirsel_core_layout::PtRef {
                    self.0.resolve_pt(p.index())
                }
            }
            pt.map_refs(&mut PtMapper(self));
            let id = match self.module.pointees.iter().position(|p| *p == pt) {
                Some(i) => hirsel_core_layout::PtRef(i as u32),
                None => {
                    let i = hirsel_core_layout::PtRef(self.module.pointees.len() as u32);
                    self.module.pointees.push(pt);
                    i
                }
            };
            self.pts[idx] = Some(id);
            id
        }

        fn resolve_sig(&mut self, idx: usize) -> SigId {
            if let Some(id) = self.sigs[idx] {
                return id;
            }
            let mut sig = self.closure.signatures[idx].clone();
            for param in &mut sig.params {
                match param {
                    Param::Value(Ty::Ptr(pt)) => *pt = self.resolve_pt(pt.index()),
                    Param::Address { place, .. } => match place {
                        PlaceTy::Declared(id) => *id = self.rows[id.index()],
                        PlaceTy::Value(Ty::Ptr(pt)) => *pt = self.resolve_pt(pt.index()),
                        _ => {}
                    },
                    _ => {}
                }
            }
            for r in &mut sig.results {
                if let Ty::Ptr(pt) = r {
                    *pt = self.resolve_pt(pt.index());
                }
            }
            sig.dest = sig.dest.map(|id| self.rows[id.index()]);
            let id = match self.module.signatures.iter().position(|s| *s == sig) {
                Some(i) => SigId(i as u32),
                None => {
                    let i = SigId(self.module.signatures.len() as u32);
                    self.module.signatures.push(sig);
                    i
                }
            };
            self.sigs[idx] = Some(id);
            id
        }
    }
    let (sigs, pts) = {
        let mut r = Resolver {
            module,
            closure,
            rows: &rows,
            sigs: vec![None; closure.signatures.len()],
            pts: vec![None; closure.pointees.len()],
        };
        for i in 0..closure.signatures.len() {
            r.resolve_sig(i);
        }
        for i in 0..closure.pointees.len() {
            r.resolve_pt(i);
        }
        (
            r.sigs.into_iter().map(Option::unwrap).collect::<Vec<_>>(),
            r.pts.into_iter().map(Option::unwrap).collect::<Vec<_>>(),
        )
    };
    struct MapClosure<'a> {
        rows: &'a [TypeId],
        sigs: &'a [SigId],
        pts: &'a [PtId],
    }
    impl hirsel_core_layout::RefMap for MapClosure<'_> {
        fn ty(&mut self, r: TypeRef) -> TypeRef {
            TypeRef(self.rows[r.index()].0)
        }
        fn sig(&mut self, s: hirsel_core_layout::SigRef) -> hirsel_core_layout::SigRef {
            hirsel_core_layout::SigRef(self.sigs[s.0 as usize].0)
        }
        fn pointee(&mut self, p: hirsel_core_layout::PtRef) -> hirsel_core_layout::PtRef {
            self.pts[p.index()]
        }
    }
    let mut map_closure = MapClosure {
        rows: &rows,
        sigs: &sigs,
        pts: &pts,
    };
    for (position, id) in fresh {
        let row = &closure.rows[position];
        let mut shape = row.shape.clone();
        shape.map_refs(&mut map_closure);
        let [finalizer, clone, codec, key_codec] = &row.hooks;
        shape.finalizer = finalizer
            .as_ref()
            .map(|hook| FuncRef(import_hook(module, &rows, &pts, hook).0));
        shape.clone = clone
            .as_ref()
            .map(|hook| FuncRef(import_hook(module, &rows, &pts, hook).0));
        shape.codec = codec
            .as_ref()
            .map(|hook| FuncRef(import_hook(module, &rows, &pts, hook).0));
        shape.key_codec = key_codec
            .as_ref()
            .map(|hook| FuncRef(import_hook(module, &rows, &pts, hook).0));
        module.types[id.index()] = hirsel_core_layout::Row::new(shape);
    }
    for (position, id) in existing {
        let [_, _, codec, key_codec] = &closure.rows[position].hooks;
        let need_codec = codec.is_some() && module.types[id.index()].codec.is_none();
        let need_key = key_codec.is_some() && module.types[id.index()].key_codec.is_none();
        if need_codec {
            let func = FuncRef(import_hook(module, &rows, &pts, codec.as_ref().unwrap()).0);
            std::sync::Arc::make_mut(&mut module.types[id.index()]).codec = Some(func);
        }
        if need_key {
            let func = FuncRef(import_hook(module, &rows, &pts, key_codec.as_ref().unwrap()).0);
            std::sync::Arc::make_mut(&mut module.types[id.index()]).key_codec = Some(func);
        }
    }
    let root = rows[0];
    let want_codec = closure.rows.iter().any(|r| r.hooks[2].is_some());
    let want_key = closure.rows.iter().any(|r| r.hooks[3].is_some());
    let check_kind = hirsel_core_ir::ClosureKind::from_flags(want_codec, want_key);
    if module.closure_with_kind(root, check_kind).hash != closure.hash {
        return Err(format!(
            "instance argument {}: this module's row of that name is another type",
            closure.rows[0].shape.name
        ));
    }
    Ok(root)
}

fn remap_sig(sig: &mut Signature, rows: &[TypeId], pts: &[PtId]) {
    for param in &mut sig.params {
        match param {
            Param::Value(Ty::Ptr(pt)) => *pt = pts[pt.index()],
            Param::Address { place, .. } => match place {
                PlaceTy::Declared(id) => *id = rows[id.index()],
                PlaceTy::Value(Ty::Ptr(pt)) => *pt = pts[pt.index()],
                _ => {}
            },
            _ => {}
        }
    }
    for r in &mut sig.results {
        if let Ty::Ptr(pt) = r {
            *pt = pts[pt.index()];
        }
    }
    sig.dest = sig.dest.map(|id| rows[id.index()]);
}

/// The row of a closure row's hook in `module`: the row of its instance, or a new
/// signature-only row the instance collector resolves as any other callee.
fn import_hook(module: &mut Module, rows: &[TypeId], pts: &[PtId], hook: &ClosureHook) -> FuncId {
    let key = InstanceKey {
        definition: hook.definition.clone(),
        arguments: hook.arguments.iter().map(|&p| rows[p as usize]).collect(),
        dictionaries: hook.dictionaries.clone(),
    };
    if let Some(row) = module
        .functions
        .iter()
        .position(|g| module.instances[g.instance.index()] == key)
    {
        return FuncId(row as u32);
    }
    let mut signature = hook.signature.clone();
    remap_sig(&mut signature, rows, pts);
    let signature = match module.signatures.iter().position(|s| *s == signature) {
        Some(i) => SigId(i as u32),
        None => {
            module.signatures.push(signature);
            SigId(module.signatures.len() as u32 - 1)
        }
    };
    let instance = InstanceId(module.instances.len() as u32);
    module.instances.push(key);
    module.functions.push(Function {
        versioned: false,
        cold: false,
        pack_export: false,
        instance,
        signature,
        body: None,
    });
    FuncId(module.functions.len() as u32 - 1)
}
