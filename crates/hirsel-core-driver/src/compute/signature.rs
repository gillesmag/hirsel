use super::*;
use hirsel_core_front::{Mode, TyId, TyRead};

pub(super) fn export(
    program: &Program<'_>,
    path: &DefPath,
    resolver: &mut hirsel_core_materialize::Resolver,
) -> io::Result<ComputeExport> {
    let fail = |why: &str| io::Error::other(format!("{path}: {why}"));
    let function = program
        .function(path)
        .ok_or_else(|| fail("expected a function"))?;
    if let Some(how) = program.index.module_containment(function.site.module) {
        return Err(fail(&format!("{how:?} foreign call")));
    }
    if function.waits || function.is_test || !function.generics.is_empty() {
        return Err(fail("compute requires a closed synchronous function"));
    }
    if !function.anchors.is_empty() || !function.region_anchors.is_empty() {
        return Err(fail("compute requires an owned result"));
    }
    let mut codecs = BTreeSet::new();
    let mut schema = |ty: TyId| {
        let name = program.types.layout_name(&program.decls, ty);
        if crate::reachability::authority::held_capabilities(program, ty) != 0 {
            return Err(fail(&format!("boundary carries a capability in {name}")));
        }
        if crate::reachability::authority::holds_function(program, ty) {
            return Err(fail(&format!("boundary carries a callable in {name}")));
        }
        if matches!(
            program.kind(ty),
            hirsel_core_front::Kind::Resource
                | hirsel_core_front::Kind::Scoped
                | hirsel_core_front::Kind::Region
        ) {
            return Err(fail(&format!("resource or borrowed boundary type {name}")));
        }
        schema::checked(program, ty, &mut codecs, resolver)
            .map_err(|why| fail(&format!("{name}: {why}")))
    };
    let mut parameters = Vec::new();
    for param in &function.params {
        if param.mode == Mode::Mut {
            return Err(fail("mutable export parameter"));
        }
        parameters.push(schema(param.ty)?);
    }
    let result = schema(function.result)?;
    Ok(ComputeExport {
        definition: path.clone(),
        stub_path: path
            .0
            .modules
            .iter()
            .chain([&path.0.name])
            .cloned()
            .collect(),
        modes: function.params.iter().map(|p| p.mode).collect(),
        parameter_names: function
            .params
            .iter()
            .map(|p| program.index.symbols.text(p.name).to_owned())
            .collect(),
        parameters,
        result,
        codecs,
    })
}
