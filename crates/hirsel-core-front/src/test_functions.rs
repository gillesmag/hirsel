//! PROG-4 is a declaration contract. References use resolved identities, so local
//! shadowing stays ordinary and an installed library keeps the same restriction.
use crate::{Def, ERROR, ItemRef, Mode, Program, TyId, TyKind, UNIT, refusal};
use hirsel_core_resolve::Target;
use hirsel_core_syntax::NodeKind;
use rustc_hash::FxHashSet as HashSet;

/// The capability types the host grants (CAP-4). A test takes any of them; an entry
/// takes these and `Args`.
pub(crate) const GRANTS: [&str; 20] = [
    "Dir",
    "Net",
    "Clock",
    "Random",
    "Stdout",
    "Stderr",
    "Stdin",
    "Env",
    "Process",
    "Tasks",
    "Secret",
    "Foreign",
    "Exec",
    "Cred",
    "Compiler",
    "Loader",
    "Places",
    "Seed",
    "Telemetry",
    "TelemetrySource",
];

/// The grants but the last, `TelemetrySource`: the sink's read side is the toolchain
/// Telemetry Unit's alone (CAP-11), and no test takes it.
const ORDINARY: &[&str] = GRANTS.split_last().unwrap().1;

/// The grant types `fd`, an entry, may take besides `Args`.
pub(crate) fn entry_grants(p: &Program<'_>, fd: &crate::FnDecl) -> &'static [&'static str] {
    let package = &fd.path.0.package;
    if package.is_toolchain_telemetry(p.index.supplied_by_toolchain(package)) {
        &GRANTS
    } else {
        ORDINARY
    }
}

pub(crate) fn check(p: &mut Program<'_>) {
    let library_has_tests = p.has_test_functions;
    let tests: HashSet<ItemRef> = (p.fns.base_len()..p.fns.len())
        .filter(|&f| p.fns[f].is_test)
        .map(|f| p.fns[f].at)
        .collect();
    p.has_test_functions |= !tests.is_empty();
    if !p.has_test_functions {
        return;
    }
    let core = |ty: TyId, names: &[&str]| match p.types.kind(ty) {
        TyKind::Adt(d, args) => {
            let path = &p.decls[d.index()].path;
            crate::decls::is_grant_type(path, names).then_some(args.as_slice())
        }
        _ => None,
    };
    for f in p.fns.base_len()..p.fns.len() {
        let fd = &p.fns[f];
        if !fd.is_test {
            continue;
        }
        if !fd.generics.is_empty() {
            let item = p.item(fd.at);
            let generics = item
                .tree
                .children(item.root)
                .iter()
                .copied()
                .find(|&n| item.tree.node(n).kind == NodeKind::Generics)
                .unwrap();
            p.refusals.push(refusal(
                "PROG-4",
                p.site(fd.at, generics),
                "a test takes no type parameters",
            ));
        }
        for param in &fd.params {
            if param.ty != ERROR && (param.mode != Mode::View || core(param.ty, ORDINARY).is_none())
            {
                p.refusals.push(refusal(
                    "PROG-4",
                    param.site,
                    "a test parameter is an unmarked capability",
                ));
            }
        }
        if fd.result != ERROR && core(fd.result, &["Result"]).is_none_or(|a| a[0] != UNIT) {
            p.refusals.push(refusal(
                "PROG-4",
                fd.result_site,
                "a test returns `Result[(), E]`",
            ));
        }
    }
    for (module, items) in p.items.iter().enumerate() {
        for (item, info) in items.iter().enumerate() {
            let at = ItemRef {
                module: module as u32,
                item: item as u32,
            };
            if tests.contains(&at) {
                continue;
            }
            for named in &info.resolution.names {
                if let Target::Definition(id) = named.target
                    && (library_has_tests || (id.0 as usize) >= p.by_definition.base_len())
                    && let Some(Def::Fn(f)) = p.by_definition[id.0 as usize]
                    && (library_has_tests || (f as usize) >= p.fns.base_len())
                    && p.fns[f as usize].is_test
                {
                    let mut r = refusal(
                        "PROG-4",
                        p.site(at, named.node),
                        "only another test function may name a test function",
                    );
                    r.causal
                        .push(hirsel_core_resolve::Cause::declared(p.fns[f as usize].site));
                    p.refusals.push(r);
                }
            }
        }
    }
}
