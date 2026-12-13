//! Sufficient evidence only. A declaration-authority card stops at the defining package
//! of a lent implementation. Here an unexamined or indirect implementation is not proof.
use super::purity::{Condition, Failure, Proof};
use crate::CheckProduct;
use hirsel_core_front::{
    CODEC, DeclBody, FnDecl, INERT, Kind, Mode, Program, Repr, TyId, TyKind, has_bounds,
};
use hirsel_core_ids::{DefPath, PackageId};
use hirsel_core_ir::{Callee, RtOp};
use hirsel_core_resolve::{CorpusManifest, DefinitionKind};
use std::collections::{BTreeMap, BTreeSet};
use std::io;

fn data(p: &Program<'_>, ty: TyId) -> bool {
    // Validate even phantom arguments. Neither `inert` nor layout erasure implies
    // an instantiated API took only owned codec data.
    use hirsel_core_front::Role;
    let mut seen = BTreeSet::new();
    let mut todo = vec![ty];
    while let Some(ty) = todo.pop() {
        if !seen.insert(ty) {
            continue;
        }
        match p.types.kind(ty) {
            TyKind::Unit | TyKind::Scalar(_) => (),
            TyKind::Array(t, _) => todo.push(*t),
            TyKind::Tuple(ts) => todo.extend(ts),
            TyKind::Adt(id, ts) => {
                let d = &p.decls[id.index()];
                todo.extend(ts);
                if d.structural || matches!(d.role, Some(Role::List | Role::String | Role::Map)) {
                    // Core-owned data containers; every element/argument is checked below.
                } else if d.role.is_none()
                    && !d.opaque
                    && d.generics.is_empty()
                    && d.repr == Repr::Own
                    && d.finalizer.is_none()
                    && d.clone_body.is_none()
                    && d.extra.as_ref().is_none_or(|e| e.validate.is_none())
                {
                    todo.extend(d.all_fields().map(|f| f.ty));
                    if let DeclBody::Alias(t) = d.body {
                        todo.push(t);
                    }
                } else {
                    return false;
                }
            }
            _ => return false,
        }
        if !matches!(p.kind(ty), Kind::Plain | Kind::Own)
            || has_bounds(&p.decls, &p.types, ty, &[]) & (CODEC | INERT) != (CODEC | INERT)
        {
            return false;
        }
    }
    true
}

fn function_boundary(p: &Program<'_>, f: &FnDecl) -> Result<(), String> {
    if !f.generics.is_empty() {
        return Err("generic function".into());
    }
    if !f.anchors.is_empty() || !f.region_anchors.is_empty() {
        return Err("borrowed result or region anchor".into());
    }
    if !data(p, f.result) {
        return Err("result requires owned inert codec data".into());
    }
    for param in &f.params {
        if !data(p, param.ty) {
            return Err(format!(
                "parameter {} requires owned inert codec data",
                p.index.symbols.text(param.name)
            ));
        }
        if param.mode != Mode::Take
            && !(param.mode == Mode::View
                && matches!(p.types.kind(param.ty), TyKind::Scalar(_) | TyKind::Unit))
        {
            return Err(format!(
                "parameter {} has unsupported mode {:?}",
                p.index.symbols.text(param.name),
                param.mode
            ));
        }
    }
    Ok(())
}

fn type_boundary(
    p: &Program<'_>,
    d: &hirsel_core_front::TypeDecl,
    public: bool,
) -> Option<&'static str> {
    if !d.generics.is_empty() {
        Some("generic type")
    } else if d.repr != Repr::Own {
        Some("type does not use owned representation")
    } else if d.opaque {
        Some("opaque type")
    } else if d.finalizer.is_some() {
        Some("custom finalizer")
    } else if d.clone_body.is_some() {
        Some("custom clone")
    } else if d.summary.holds != 0 {
        Some("type holds authority")
    } else if d.extra.as_ref().is_some_and(|e| e.validate.is_some()) {
        Some("custom validator")
    } else if public && d.declared & CODEC == 0 {
        Some("public type does not declare codec")
    } else if public
        && (!d.all_fields().all(|f| data(p, f.ty))
            || matches!(d.body, DeclBody::Alias(t) if !data(p, t)))
    {
        Some("public type requires owned inert codec fields")
    } else {
        None
    }
}

fn body(product: &CheckProduct, path: &DefPath) -> io::Result<Result<BTreeSet<DefPath>, Failure>> {
    let failed = |detail| Ok(Err(Failure::new(Condition::BodyBoundary, path, detail)));
    let Some(record) = product.definitions.get(path) else {
        return failed("missing checked body".into());
    };
    if record.check.function.is_none() {
        return failed("missing checked function".into());
    }
    if record.check.template.is_some() {
        return failed("unspecialized checked body".into());
    }
    if !record.check.refusals.is_empty()
        || !record.incomplete.is_empty()
        || record.check.resource_refusal.is_some()
    {
        return failed("body check refused or incomplete".into());
    }
    let ir = record.ir()?;
    if ir
        .functions
        .iter()
        .filter_map(|f| f.body.as_ref())
        .flat_map(|b| &b.calls)
        .any(|c| !matches!(c.callee, Callee::Direct(_) | Callee::Runtime(_)))
    {
        return failed("indirect call".into());
    }
    if ir.instances.iter().any(|key| !key.dictionaries.is_empty()) {
        return failed("specialization relies on dictionaries".into());
    }
    let deps = &record.authority;
    if !deps.body.bound.is_empty() || deps.calls.iter().any(|c| !c.arguments.is_empty()) {
        return failed("callable bound or argument entails an indirect call".into());
    }
    if let Some(op) = deps.runtime.iter().find(|op| {
        !matches!(
            op,
            RtOp::CompareBytes
                | RtOp::StaticString
                | RtOp::ZeroBytes
                | RtOp::Sha256Blocks
                | RtOp::Sha512Blocks
                | RtOp::StaticFrozen
                | RtOp::CheckCancel
        )
    }) {
        return failed(format!("unsupported runtime operation {op:?}"));
    }
    Ok(Ok(deps
        .calls
        .iter()
        .map(|call| call.definition.clone())
        .chain(record.check.computed.iter().cloned())
        .collect()))
}

pub(crate) fn proven(
    p: &Program<'_>,
    product: &CheckProduct,
    inputs: &CorpusManifest,
    entry: &DefPath,
) -> io::Result<BTreeMap<PackageId, Proof>> {
    if !product.accepted() {
        return Ok(BTreeMap::new());
    }
    let mut inventory = BTreeMap::<_, Vec<_>>::new();
    for (key, def) in product.index.definitions() {
        let path = product.index.definition_path(key);
        inventory
            .entry(path.0.package.clone())
            .or_default()
            .push((path, *def));
    }
    let constants: BTreeMap<_, _> = p.constants.iter().map(|c| (&c.path, c)).collect();
    let types: BTreeMap<_, _> = p.decls.iter().map(|d| (&d.path, d)).collect();
    let packages: BTreeMap<_, _> = inputs
        .packages
        .iter()
        .map(|pkg| (&pkg.package, pkg))
        .collect();
    let mut proofs = BTreeMap::new();
    let mut bodies = BTreeMap::new();
    for package in &inputs.packages {
        if package.package == entry.0.package
            || package.toolchain
            || package.namespace.as_ref().is_none_or(|n| n.root.is_none())
        {
            continue;
        }
        let proof = 'proof: {
            let mut closure = BTreeSet::new();
            let mut todo = vec![&package.package];
            while let Some(next) = todo.pop() {
                if !closure.insert(next) {
                    continue;
                }
                let failed = |condition, detail| Failure::package(condition, next, detail);
                let Some(pkg) = packages.get(next) else {
                    break 'proof Err(failed(
                        Condition::UncheckedPackage,
                        "dependency is outside the checked closure".into(),
                    ));
                };
                if let Some(source) = pkg.sources.iter().find(|s| s.foreign.is_some()) {
                    break 'proof Err(failed(
                        Condition::ForeignInput,
                        format!("foreign module {}", source.modules.join("/")),
                    ));
                }
                if let Some(ns) = &pkg.namespace {
                    if let Some(module) = ns.foreign_inputs.keys().next() {
                        break 'proof Err(failed(
                            Condition::ForeignInput,
                            format!("foreign input for module {}", module.join("/")),
                        ));
                    }
                    if let Some((dep, alias, mask)) =
                        ns.authority.iter().find(|(_, _, mask)| *mask != 0)
                    {
                        let kinds = crate::reachability::authority::card::names(*mask).join(", ");
                        let edge = alias
                            .rsplit_once(": ")
                            .map_or(alias.as_str(), |(_, edge)| edge);
                        break 'proof Err(failed(
                            Condition::DependencyAuthority,
                            format!("{edge} from {}@{} allows {kinds}", dep.name, dep.version),
                        ));
                    }
                }
                todo.extend(&pkg.dependencies);
            }
            let Some(defs) = inventory.get(&package.package) else {
                break 'proof Err(Failure::package(
                    Condition::UncheckedPackage,
                    &package.package,
                    "no checked declarations",
                ));
            };
            let mut roots = Vec::new();
            for (path, def) in defs {
                let failed = |condition, detail| Failure::new(condition, path, detail);
                match def.kind {
                    DefinitionKind::Constant => {
                        let Some(c) = constants.get(path) else {
                            break 'proof Err(failed(
                                Condition::DefinitionUnavailable,
                                "missing constant declaration",
                            ));
                        };
                        if !data(p, c.ty) {
                            break 'proof Err(failed(
                                Condition::ConstantBoundary,
                                "constant requires owned inert codec data",
                            ));
                        }
                        if c.value.is_none() && !c.computed {
                            break 'proof Err(failed(
                                Condition::ConstantBoundary,
                                "constant has no checked value",
                            ));
                        }
                        if c.computed {
                            roots.push(path.clone());
                        }
                    }
                    DefinitionKind::Function => {
                        let Some(f) = p.function(path) else {
                            break 'proof Err(failed(
                                Condition::DefinitionUnavailable,
                                "missing function declaration",
                            ));
                        };
                        let why = if !f.generics.is_empty() {
                            Some("generic function".into())
                        } else if f.is_test {
                            Some("test function".into())
                        } else if def.visibility.is_public() {
                            function_boundary(p, f).err()
                        } else {
                            None
                        };
                        if let Some(why) = why {
                            break 'proof Err(Failure::new(Condition::FunctionBoundary, path, why));
                        }
                        roots.push(path.clone());
                    }
                    DefinitionKind::Type => {
                        let Some(d) = types.get(path) else {
                            break 'proof Err(failed(
                                Condition::DefinitionUnavailable,
                                "missing type declaration",
                            ));
                        };
                        if let Some(why) = type_boundary(p, d, def.visibility.is_public()) {
                            break 'proof Err(failed(Condition::TypeBoundary, why));
                        }
                    }
                    DefinitionKind::Clone => {
                        break 'proof Err(failed(
                            Condition::TypeBoundary,
                            "custom clone declaration",
                        ));
                    }
                }
            }
            let mut seen = BTreeSet::new();
            while let Some(path) = roots.pop() {
                if !seen.insert(path.clone()) {
                    continue;
                }
                if !closure.contains(&path.0.package) {
                    break 'proof Err(Failure::new(
                        Condition::CrossPackageBoundary,
                        &path,
                        "body is outside the checked dependency closure",
                    ));
                }
                let next = match bodies.entry(path.clone()) {
                    std::collections::btree_map::Entry::Occupied(e) => e.into_mut(),
                    std::collections::btree_map::Entry::Vacant(e) => {
                        e.insert(body(product, &path)?)
                    }
                };
                let next = match next {
                    Ok(next) => next,
                    Err(why) => break 'proof Err(why.clone()),
                };
                for child in next.iter() {
                    if path.0.package != child.0.package {
                        let why = if let Some(f) = p.function(child) {
                            function_boundary(p, f).err()
                        } else if constants.get(child).is_some_and(|c| data(p, c.ty)) {
                            None
                        } else {
                            Some("requires a checked data constant or direct function".into())
                        };
                        if let Some(why) = why {
                            break 'proof Err(Failure::new(
                                Condition::CrossPackageBoundary,
                                child,
                                format!("from {path}: {why}"),
                            ));
                        }
                    }
                    roots.push(child.clone());
                }
            }
            Ok(())
        };
        proofs.insert(package.package.clone(), proof);
    }
    // A pure scalar signature alone doesn't show whether the wrapper called it or
    // transported its code pointer. Inspect the checked incoming references too.
    let mut remaining = proofs.values().filter(|proof| proof.is_ok()).count();
    for (caller, record) in &product.definitions {
        if remaining == 0 {
            break;
        }
        // A descriptor can cross without there being a direct call in this body.
        // Inspect its instance inventory rather than using the called-functions filter.
        if inputs
            .packages
            .iter()
            .any(|pkg| pkg.toolchain && pkg.package == caller.0.package)
        {
            continue;
        }
        let ir = record.ir()?;
        for f in &ir.functions {
            let Some(body) = &f.body else { continue };
            for inst in &body.insts {
                if let hirsel_core_ir::Inst::FunctionRef { function, .. }
                | hirsel_core_ir::Inst::DescriptorRef { function, .. } = inst
                {
                    let callee =
                        &ir.instances[ir.functions[function.index()].instance.index()].definition;
                    if callee.0.package != caller.0.package
                        && let Some(proof @ Ok(())) = proofs.get_mut(&callee.0.package)
                    {
                        *proof = Err(Failure::new(
                            Condition::IncomingFunctionReference,
                            callee,
                            format!("function or descriptor reference from {caller}"),
                        ));
                        remaining -= 1;
                    }
                }
            }
        }
    }
    Ok(proofs)
}
