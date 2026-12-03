use super::*;

/// LANG-12: a constant constructor with no expected type leaves every type
/// argument its payloads do not fix open. Name the constructor and them.
pub(super) fn open_constructor(
    p: &Program<'_>,
    d: DeclId,
    found: &[Option<TyId>],
    case: Option<u32>,
) -> Option<String> {
    let decl = &p.decls[d.index()];
    let open: Vec<String> = decl
        .generics
        .iter()
        .zip(found)
        .filter(|(_, found)| found.is_none())
        .map(|(generic, _)| format!("`{}`", p.index.symbols.text(generic.name)))
        .collect();
    if open.is_empty() {
        return None;
    }
    let constructor = match case {
        Some(case) => match &decl.body {
            DeclBody::Variant(cases) => cases[case as usize].name.as_str(),
            _ => decl.path.0.name.as_str(),
        },
        None => decl.path.0.name.as_str(),
    };
    Some(format!(
        "{} of `{constructor}` is still open: nothing here fixes it; write the type on the \
         `let`, or ascribe the value",
        open.join(", ")
    ))
}
