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
    let mut sigs = Vec::with_capacity(closure.signatures.len());
    for sig in &closure.signatures {
        let mut sig = sig.clone();
        for param in &mut sig.params {
            if let Param::Address {
                place: PlaceTy::Declared(id),
                ..
            } = param
            {
                *id = rows[id.index()];
            }
        }
        sig.dest = sig.dest.map(|id| rows[id.index()]);
        let id = match module.signatures.iter().position(|s| *s == sig) {
            Some(i) => SigId(i as u32),
            None => {
                module.signatures.push(sig);
                SigId(module.signatures.len() as u32 - 1)
            }
        };
        sigs.push(id);
    }
    struct MapClosure<'a> {
        rows: &'a [TypeId],
        sigs: &'a [SigId],
    }
    impl hirsel_core_layout::RefMap for MapClosure<'_> {
        fn ty(&mut self, r: TypeRef) -> TypeRef {
            TypeRef(self.rows[r.index()].0)
        }
        fn sig(&mut self, s: hirsel_core_layout::SigRef) -> hirsel_core_layout::SigRef {
            hirsel_core_layout::SigRef(self.sigs[s.0 as usize].0)
        }
    }
    let mut map_closure = MapClosure {
        rows: &rows,
        sigs: &sigs,
    };
    for (position, id) in fresh {
        let row = &closure.rows[position];
        let mut shape = row.shape.clone();
        shape.map_refs(&mut map_closure);
        let [finalizer, clone, codec, key_codec] = &row.hooks;
        shape.finalizer = finalizer
            .as_ref()
            .map(|hook| FuncRef(import_hook(module, &rows, hook).0));
        shape.clone = clone
            .as_ref()
            .map(|hook| FuncRef(import_hook(module, &rows, hook).0));
        shape.codec = codec
            .as_ref()
            .map(|hook| FuncRef(import_hook(module, &rows, hook).0));
        shape.key_codec = key_codec
            .as_ref()
            .map(|hook| FuncRef(import_hook(module, &rows, hook).0));
        module.types[id.index()] = hirsel_core_layout::Row::new(shape);
    }
    for (position, id) in existing {
        let [_, _, codec, key_codec] = &closure.rows[position].hooks;
        let need_codec = codec.is_some() && module.types[id.index()].codec.is_none();
        let need_key = key_codec.is_some() && module.types[id.index()].key_codec.is_none();
        if need_codec {
            let func = FuncRef(import_hook(module, &rows, codec.as_ref().unwrap()).0);
            std::sync::Arc::make_mut(&mut module.types[id.index()]).codec = Some(func);
        }
        if need_key {
            let func = FuncRef(import_hook(module, &rows, key_codec.as_ref().unwrap()).0);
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

/// The row of a closure row's hook in `module`: the row of its instance, or a new
/// signature-only row the instance collector resolves as any other callee.
fn import_hook(module: &mut Module, rows: &[TypeId], hook: &ClosureHook) -> FuncId {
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
    for param in &mut signature.params {
        if let Param::Address {
            place: PlaceTy::Declared(id),
            ..
        } = param
        {
            *id = rows[id.index()];
        }
    }
    signature.dest = signature.dest.map(|id| rows[id.index()]);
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
