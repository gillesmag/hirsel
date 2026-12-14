//! Check's part of an entry binding, read from the declaration table.
use hirsel_core_front::Program;
use hirsel_core_ids::DefPath;
use hirsel_core_ir::normal::EntryParameter;
use serde::{Deserialize, Serialize};

/// Check's part of an entry binding, from the declaration table alone.
pub(crate) fn bind_entry(p: &mut Program<'_>, entry: &DefPath, test: bool) -> EntryBinding {
    use hirsel_core_front::TyKind;
    let binding = (|| {
        let fd = p.function(entry).ok_or("entry declaration unavailable")?;
        let unit = test && matches!(p.types.kind(fd.result), TyKind::Unit);
        let error_ty = if unit {
            None
        } else {
            let TyKind::Adt(result, args) = p.types.kind(fd.result) else {
                return Err("PROG-3 requires Result[(), E]");
            };
            if p.decls[result.index()].path != DefPath::from_full("core@1/core/Result").unwrap()
                || args.len() != 2
                || !matches!(p.types.kind(args[0]), TyKind::Unit)
            {
                return Err("PROG-3 requires Result[(), E]");
            }
            Some(args[1])
        };
        let exit = error_ty.is_some_and(|ty| {
            matches!(
                p.types.kind(ty),
                TyKind::Adt(d, a) if a.is_empty()
                    && p.decls[d.index()].path == DefPath::from_full("core@1/core/Exit").unwrap()
            )
        });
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
                let hub = matches!(ty.as_str(), "core@1/places/Hub" | "core@1/places/ChildCall")
                    .then(|| crate::codec_schema::hub_schemas(p, args))
                    .transpose()?;
                Ok(EntryParameter {
                    ty,
                    hub,
                    name: p.index.symbols.text(param.name).to_owned(),
                })
            })
            .collect::<Result<Vec<_>, &str>>()?;
        let error = error_ty
            .filter(|_| !exit)
            .map(|ty| crate::entry_show::describe(&mut p.types, &p.decls, ty));
        Ok(EntryDecl {
            unit,
            exit,
            error,
            parameters,
        })
    })()
    .map_err(str::to_owned);
    (entry.clone(), binding)
}

/// The part of an entry's binding that check reads from the declaration
/// table, while it is live: the error is `Exit`, and the provider parameters.
#[derive(Clone, Serialize, Deserialize)]
pub struct EntryDecl {
    pub(crate) unit: bool,
    pub(crate) exit: bool,
    /// `E` described from its declarations, unless it is `Exit`.
    pub(crate) error: Option<crate::entry_show::ErrorShown>,
    pub parameters: Vec<EntryParameter>,
}
pub(crate) type EntryBinding = (DefPath, Result<EntryDecl, String>);

/// The entry's ABI: its result's recipe, where an `Exit` status sits in it,
/// and its provider parameters. Read from the entry body's module, in the
/// build; the declaration part comes from check.
#[derive(Clone, Serialize, Deserialize)]
pub struct EntryAbi {
    pub recipe: hirsel_core_layout::Recipe,
    pub exit_offset: Option<u64>,
    /// PROG-3: the text of an `Error(e)` whose `E` is not `Exit`.
    pub(crate) error_text: Option<hirsel_core_layout::show::Show>,
    pub parameters: Vec<EntryParameter>,
}
