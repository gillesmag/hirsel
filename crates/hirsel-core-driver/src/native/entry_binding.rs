use super::*;

/// A cleanup module's own instance: its last.
pub(crate) fn cleanup_identity(module: &Module) -> Identity {
    module.identity(hirsel_core_ir::InstanceId(
        module.instances.len() as u32 - 1,
    ))
}

/// Check's part of an entry binding, from the declaration table alone.
pub(crate) fn bind_entry(p: &mut Program<'_>, entry: &DefPath) -> EntryBinding {
    use hirsel_core_front::TyKind;
    let binding = (|| {
        let fd = p.function(entry).ok_or("entry declaration unavailable")?;
        let TyKind::Adt(result, args) = p.types.kind(fd.result) else {
            return Err("PROG-3 requires Result[(), E]");
        };
        let result = &p.decls[result.index()];
        if result.path != DefPath::from_full("core@1/core/Result").unwrap()
            || args.len() != 2
            || !matches!(p.types.kind(args[0]), TyKind::Unit)
        {
            return Err("PROG-3 requires Result[(), E]");
        }
        let exit = matches!(
            p.types.kind(args[1]),
            TyKind::Adt(d, a) if a.is_empty()
                && p.decls[d.index()].path == DefPath::from_full("core@1/core/Exit").unwrap()
        );
        let error_ty = args[1];
        let parameters = fd
            .params
            .iter()
            .map(|param| {
                let TyKind::Adt(d, args) = p.types.kind(param.ty) else {
                    return Err("entry parameter has no provider handle type");
                };
                let mut ty = p.decls[d.index()].path.to_string();
                if ty == "core@1/core/Foreign" {
                    let [argument] = args.as_slice() else {
                        return Err("Foreign requires its interface");
                    };
                    let TyKind::Adt(interface, _) = p.types.kind(*argument) else {
                        return Err("Foreign requires its interface");
                    };
                    ty.push('[');
                    ty.push_str(&p.decls[interface.index()].path.to_string());
                    ty.push(']');
                }
                Ok(EntryParameter {
                    ty,
                    name: p.index.symbols.text(param.name).to_owned(),
                })
            })
            .collect::<Result<Vec<_>, &str>>()?;
        let error = (!exit).then(|| crate::entry_show::describe(&mut p.types, &p.decls, error_ty));
        Ok(EntryDecl {
            exit,
            error,
            parameters,
        })
    })()
    .map_err(str::to_owned);
    (entry.clone(), binding)
}
