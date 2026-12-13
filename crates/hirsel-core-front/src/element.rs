use crate::decls::{H_CAPABILITY, H_REGION, H_RESOURCE, H_SCOPED, TypeDecl, bounded, holds_of};
use crate::types::*;
use hirsel_core_ids::DefPath;
use hirsel_core_resolve::{ModuleId, NameIndex};

const H_ELEMENT_FORBIDDEN: u8 = H_RESOURCE | H_CAPABILITY | H_SCOPED | H_REGION;
pub(crate) const WANTED: &str = "no resource, capability, view, scoped value or region reference";
pub(crate) const MESSAGE: &str =
    "a Cell's element holds no resource, capability, view, scoped value or region reference";

const MODULES: [&str; 1] = ["cell"];

pub(crate) fn refused(
    decls: &crate::Rows<TypeDecl>,
    t: &impl TyRead,
    ty: TyId,
    params: &[u16],
) -> bool {
    holds_of(decls, t, ty, &mut bounded(params)) & H_ELEMENT_FORBIDDEN != 0
}

pub(crate) fn parameter(path: &DefPath, i: usize) -> bool {
    let core = path.package_is("core", "1") && path.0.modules.len() == 1;
    core && MODULES.contains(&path.0.modules[0].as_str()) && !(path.0.name == "with" && i == 2)
}

pub(crate) fn exempt(index: &NameIndex, module: ModuleId) -> bool {
    MODULES
        .iter()
        .any(|name| index.symbols.find(name).and_then(|s| index.core_module(s)) == Some(module))
}
