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

/// The entry's ABI: its result's recipe, where an `Exit` status sits in it,
/// and its provider parameters. Read from the entry body's module, in the
/// build; the declaration part comes from check.
#[derive(Clone, Serialize, Deserialize)]
pub(crate) struct EntryAbi {
    pub(crate) recipe: Recipe,
    pub(crate) exit_offset: Option<u64>,
    /// PROG-3: the text of an `Error(e)` whose `E` is not `Exit`.
    pub(crate) error_text: Option<hirsel_core_layout::show::Show>,
    pub(crate) parameters: Vec<EntryParameter>,
}
/// The part of an entry's binding that check reads from the declaration
/// table, while it is live: the error is `Exit`, and the provider parameters.
#[derive(Clone, Serialize, Deserialize)]
pub struct EntryDecl {
    pub(crate) exit: bool,
    /// `E` described from its declarations, unless it is `Exit`.
    pub(crate) error: Option<crate::entry_show::ErrorShown>,
    pub parameters: Vec<EntryParameter>,
}
pub(crate) type EntryBinding = (DefPath, Result<EntryDecl, String>);
/// A Cranelift development entry record (`hirsel.core-entry.v1`): the ABI
/// read from the entry body's module, and the identity of its result cleanup.
#[derive(Serialize, Deserialize)]
pub(super) struct EntryRecord {
    pub(super) schema: u32,
    pub(super) abi: Result<EntryAbi, String>,
    pub(super) cleanup: Option<Identity>,
}
pub(super) const ENTRY_SCHEMA: u32 = 2;
pub(super) fn entry_record(store: &Store, key: ContentHash) -> io::Result<Option<EntryRecord>> {
    let record: Option<EntryRecord> = store.get(key)?.as_deref().and_then(crate::decode);
    Ok(record.filter(|r| r.schema == ENTRY_SCHEMA))
}
/// The build's part of an entry binding, from the entry body's module.
pub(super) fn entry_abi(
    decl: &EntryDecl,
    entry: &DefPath,
    product: &DefinitionProduct,
    module: &Module,
) -> Result<(EntryAbi, Option<Module>), String> {
    let function = product
        .check
        .function
        .ok_or("entry body is not fully lowered")?;
    bound_entry_abi(decl, entry, module, function)
}

pub(crate) fn bound_entry_abi(
    decl: &EntryDecl,
    entry: &DefPath,
    module: &Module,
    function: hirsel_core_ir::FuncId,
) -> Result<(EntryAbi, Option<Module>), String> {
    let binding = (|| {
        let signature = &module.signatures[module.functions[function.index()].signature.index()];
        let dest = signature
            .dest
            .ok_or("entry result has no emitted destination")?;
        let recipes =
            hirsel_core_layout::compute(&module.types).map_err(|_| "invalid entry layout")?;
        let recipe = hirsel_core_layout::Recipe::clone(&recipes[dest.index()]);
        let exit_offset = if decl.exit {
            let hirsel_core_layout::Body::Variant(cases) = &module.types[dest.index()].body else {
                return Err("entry Result needs a variant");
            };
            let Some(hirsel_core_layout::FieldTy::Inline(exit)) = cases
                .get(1)
                .and_then(|case| case.fields.first())
                .map(|field| &field.ty)
            else {
                return Err("entry Exit needs an inline result payload");
            };
            let Layout::Fixed(result) = &recipe.layout else {
                return Err("entry Result is not fixed");
            };
            let Layout::Fixed(exit) = &recipes[exit.index()].layout else {
                return Err("entry Exit is not fixed");
            };
            let offset = result
                .offsets
                .get(1)
                .and_then(|fields| fields.first())
                .zip(exit.offsets.first().and_then(|fields| fields.first()))
                .ok_or("entry Exit has no status field")?;
            Some(offset.0 + offset.1)
        } else {
            None
        };
        let error_text = decl
            .error
            .as_ref()
            .map(|e| crate::entry_show::place(e, &module.types, &recipes, dest.index()))
            .transpose()?;
        let cleanup = (!recipe.plain).then(|| result_cleanup(module, dest, entry));
        Ok((
            EntryAbi {
                recipe,
                exit_offset,
                error_text,
                parameters: decl.parameters.clone(),
            },
            cleanup,
        ))
    })();
    binding.map_err(|e: &str| e.to_owned())
}
